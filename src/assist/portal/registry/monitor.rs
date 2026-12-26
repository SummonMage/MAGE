//! Record only the reviewed sink's monitor. A target hint on its own is not
//! proof of routing: check the server's ports and links before activating.
use super::{DictRef, ObjectType, Watch, observer};
use anyhow::{Context, Result, ensure};
use pipewire as pw;
use pw::{
    properties::properties,
    spa::{
        self,
        param::{
            ParamType,
            audio::{AudioFormat, AudioInfoRaw},
        },
        pod::Pod,
        utils::Direction,
    },
    stream::{StreamFlags, StreamState},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    os::fd::OwnedFd,
    rc::Rc,
    time::{Duration, Instant},
};

const RATE: u32 = 24_000;

fn format() -> Result<Vec<u8>> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::S16LE);
    info.set_rate(RATE);
    info.set_channels(1);
    let object = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    Ok(spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(|_| anyhow::anyhow!("Cannot describe the monitor format."))?
    .0
    .into_inner())
}

fn check_format(pod: &Pod) -> Result<()> {
    use spa::param::format::{MediaSubtype, MediaType};
    ensure!(spa::param::format_utils::parse_format(pod)? == (MediaType::Audio, MediaSubtype::Raw));
    let mut info = AudioInfoRaw::new();
    info.parse(pod)?;
    ensure!(info.format() == AudioFormat::S16LE && info.rate() == RATE && info.channels() == 1);
    Ok(())
}

struct Capture {
    graph: RefCell<Graph>,
    watch: Watch,
    negotiated: Cell<bool>,
    samples: RefCell<Vec<i16>>,
    limit: usize,
}

impl Capture {
    fn process(&self, stream: &pw::stream::Stream) -> Result<()> {
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return Ok(());
        };
        let mut samples = self.samples.borrow_mut();
        if !self.graph.borrow().active || samples.len() == self.limit {
            return Ok(());
        }
        self.watch.check()?;
        ensure!(self.negotiated.get() && self.graph.borrow_mut().linked(stream.node_id())?);
        let [plane] = buffer.datas_mut() else {
            anyhow::bail!("Expected one audio plane.");
        };
        ensure!(!plane.as_raw().chunk.is_null());
        let chunk = plane.chunk();
        let start = chunk.offset() as usize;
        let len = chunk.size() as usize;
        ensure!(chunk.flags().is_empty() && matches!(chunk.stride(), 0 | 2));
        ensure!(len.is_multiple_of(2) && len <= RATE as usize * 2);
        let end = start.checked_add(len).context("Invalid monitor buffer.")?;
        let data = plane
            .data()
            .and_then(|data| data.get(start..end))
            .context("Invalid monitor buffer.")?;
        let remaining = self.limit - samples.len();
        samples.extend(
            data.as_chunks::<2>()
                .0
                .iter()
                .copied()
                .take(remaining)
                .map(i16::from_le_bytes),
        );
        Ok(())
    }
}

pub(in crate::assist::portal) async fn capture(
    guard: &OwnedFd,
    serial: u64,
    duration: Duration,
    pcm: &mut Vec<i16>,
    review: &dyn Fn(String) -> bool,
    clock: &super::super::pixels::AudioClock,
) -> Result<()> {
    ensure!(duration.subsec_nanos() == 0 && (1..=10).contains(&duration.as_secs()));
    let limit = duration.as_secs() as usize * RATE as usize;
    let state = Rc::new(Capture {
        graph: RefCell::default(),
        watch: Watch::default(),
        negotiated: Cell::new(false),
        samples: RefCell::new(Vec::with_capacity(limit)),
        limit,
    });
    // Never use a default remote. The portal's restricted connection does
    // not expose audio, so use a new connection to its verified peer.
    let main = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main, None)?;
    let core = context.connect_fd_rc(observer(guard)?, None)?;
    let failed = state.clone();
    let _errors = core
        .add_listener_local()
        .error(move |_, _, _, _| failed.watch.fail("monitor connection failed"))
        .register();
    let registry = core.get_registry_rc()?;
    let added = state.clone();
    let removed = state.clone();
    let _globals = registry
        .add_listener_local()
        .global(move |event| {
            if added.graph.borrow_mut().add(event, serial).is_err() {
                added.watch.fail("invalid monitor graph");
            }
        })
        .global_remove(move |id| {
            if removed.graph.borrow_mut().remove(id).is_err() {
                removed.watch.fail("monitor route removed");
            }
        })
        .register();
    state.watch.sync(&core, &main).await?;
    let sink = state.graph.borrow().sink.context("Sink unavailable.")?;
    ensure!(
        state
            .graph
            .borrow()
            .ports
            .values()
            .any(|port| { port.node == sink && port.output && port.monitor })
    );

    // A serial is local to this daemon. Keep the node's removal listener
    // on this core from the final source review through the last sample.
    let name = state
        .graph
        .borrow()
        .name
        .clone()
        .context("Missing sink name.")?;
    crate::assist::check().map_err(anyhow::Error::msg)?;
    let reviewing = Instant::now();
    ensure!(review(format!(
        "Record system output {name:?} (PipeWire serial {serial}, node {sink}) for {}s? This includes sound from other applications.",
        duration.as_secs()
    )));
    ensure!(reviewing.elapsed() <= Duration::from_secs(30));
    crate::assist::check().map_err(anyhow::Error::msg)?;
    state.watch.sync(&core, &main).await?;
    clock.allow_video();

    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "MAGE reviewed output monitor",
        properties! {
            "media.type" => "Audio",
            "media.category" => "Capture",
            "media.role" => "Production",
            "node.name" => "MageOutputMonitor",
            "target.object" => serial.to_string(),
            "stream.capture.sink" => "true",
            "node.dont-fallback" => "true",
            "node.dont-reconnect" => "true",
            "node.dont-move" => "true"
        },
    )?;
    let _stream_listener = stream
        .add_local_listener_with_user_data(state.clone())
        .state_changed(|_, state, _, new| {
            if matches!(new, StreamState::Error(_) | StreamState::Unconnected) {
                state.watch.fail("monitor disconnected");
            }
        })
        .param_changed(|_, state, id, pod| {
            if id == ParamType::Format.as_raw() {
                if pod.is_some_and(|pod| check_format(pod).is_ok()) {
                    state.negotiated.set(true);
                } else if state.negotiated.get() || pod.is_some() {
                    state.watch.fail("invalid monitor format");
                }
            }
        })
        .process(|stream, state| {
            if state.process(stream).is_err() {
                state.watch.fail("invalid monitor audio");
            }
        })
        .register()?;
    let bytes = format()?;
    stream.connect(
        Direction::Input,
        None,
        StreamFlags::AUTOCONNECT
            | StreamFlags::INACTIVE
            | StreamFlags::DONT_RECONNECT
            | StreamFlags::MAP_BUFFERS,
        &mut [Pod::from_bytes(&bytes).context("Invalid monitor format.")?],
    )?;

    // The surrounding portal deadline bounds setup and capture together.
    // Drain the registry before activation and again before publishing PCM.
    loop {
        ensure!(main.loop_().iterate(Duration::ZERO) >= 0);
        state.watch.check()?;
        let linked = state.graph.borrow_mut().linked(stream.node_id())?;
        if linked && clock.has_video() && !state.graph.borrow().active {
            state.watch.sync(&core, &main).await?;
            ensure!(state.graph.borrow_mut().linked(stream.node_id())?);
            state.graph.borrow_mut().active = true;
            stream.set_active(true)?;
        }
        if !state.samples.borrow().is_empty() {
            clock.start();
        }
        if state.samples.borrow().len() == limit {
            stream.set_active(false)?;
            state.watch.sync(&core, &main).await?;
            ensure!(state.graph.borrow_mut().linked(stream.node_id())?);
            *pcm = state.samples.take();
            return Ok(());
        }
        ensure!(
            !clock.expired(duration),
            "The monitor did not supply a complete recording."
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

struct Port {
    node: u32,
    output: bool,
    monitor: bool,
}

struct Link {
    input: u32,
    input_port: u32,
    output: u32,
    output_port: u32,
    removed: bool,
}

#[derive(Default)]
struct Graph {
    sink: Option<u32>,
    name: Option<String>,
    stream: Option<u32>,
    ports: BTreeMap<u32, Port>,
    links: BTreeMap<u32, Link>,
    active: bool,
}

impl Graph {
    fn add(&mut self, event: &pw::registry::GlobalObject<&DictRef>, serial: u64) -> Result<()> {
        let id = event.id;
        if !matches!(
            event.type_,
            ObjectType::Node | ObjectType::Port | ObjectType::Link
        ) {
            return Ok(());
        }
        let props = event.props.context("Missing graph properties.")?;
        ensure!(props.len() <= 256);
        let endpoint = |key| -> Result<u32> {
            Ok(props.get(key).context("Missing graph endpoint.")?.parse()?)
        };
        match event.type_ {
            ObjectType::Node => {
                if props.get("object.serial").and_then(|n| n.parse().ok()) == Some(serial) {
                    ensure!(props.get("media.class") == Some("Audio/Sink"));
                    ensure!(self.sink.replace(id).is_none());
                    self.name = ["node.description", "node.nick", "node.name"]
                        .into_iter()
                        .filter_map(|key| props.get(key))
                        .find(|text| {
                            !text.trim().is_empty()
                                && text.len() <= 128
                                && text
                                    .chars()
                                    .all(|c| c.is_alphanumeric() || " ._-:/()".contains(c))
                        })
                        .map(str::to_owned);
                }
            }
            ObjectType::Port => {
                ensure!(self.ports.len() < 4096);
                let port = Port {
                    node: endpoint("node.id")?,
                    output: match props.get("port.direction") {
                        Some("out") => true,
                        Some("in") => false,
                        _ => anyhow::bail!("Unknown port direction."),
                    },
                    monitor: props.get("port.monitor") == Some("true"),
                };
                ensure!(self.ports.insert(id, port).is_none());
            }
            ObjectType::Link => {
                ensure!(self.links.len() < 4096);
                let link = Link {
                    input: endpoint("link.input.node")?,
                    input_port: endpoint("link.input.port")?,
                    output: endpoint("link.output.node")?,
                    output_port: endpoint("link.output.port")?,
                    removed: false,
                };
                ensure!(!self.active || Some(link.input) != self.stream);
                ensure!(self.links.insert(id, link).is_none_or(|old| old.removed));
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn remove(&mut self, id: u32) -> Result<()> {
        ensure!(Some(id) != self.sink && Some(id) != self.stream);
        if let Some(link) = self.links.get_mut(&id) {
            ensure!(Some(link.input) != self.stream);
            link.removed = true;
        }
        if let Some(port) = self.ports.remove(&id) {
            ensure!(Some(port.node) != self.stream);
            ensure!(!port.monitor || Some(port.node) != self.sink);
        }
        Ok(())
    }

    fn linked(&mut self, stream: u32) -> Result<bool> {
        if stream == u32::MAX && self.stream.is_none() {
            return Ok(false);
        }
        let sink = self.sink.context("The selected sink is missing.")?;
        ensure!(stream != sink && *self.stream.get_or_insert(stream) == stream);
        let mut linked = false;
        for link in self.links.values().filter(|link| link.input == stream) {
            ensure!(!link.removed && link.output == sink);
            let input = self.ports.get(&link.input_port).context("Missing input.")?;
            let output = self
                .ports
                .get(&link.output_port)
                .context("Missing monitor.")?;
            ensure!(input.node == stream && !input.output);
            ensure!(output.node == sink && output.output && output.monitor);
            linked = true;
        }
        ensure!(linked || !self.active);
        Ok(linked)
    }
}
