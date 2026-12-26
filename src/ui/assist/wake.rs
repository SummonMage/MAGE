//! The normal desktop window owns the microphone, never a settings or bar window.
use super::{Context, MageView, Window};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(super) fn phrase() -> Option<String> {
    let config = crate::assist::user_config()?;
    let desktop = config.desktop;
    (desktop.enabled && desktop.backend.as_deref() == Some("assist") && desktop.wake_word)
        .then(|| config.voice.wake_word())
}

#[derive(Default)]
pub(in crate::ui) struct Wake {
    listener: Option<(String, Arc<AtomicBool>)>,
    activated: bool,
    retry: Option<Instant>,
}

impl Wake {
    pub(in crate::ui) fn stop(&mut self) {
        if let Some((_, stop)) = &self.listener {
            stop.store(true, Ordering::Relaxed);
        }
        self.activated = false;
    }

    pub(in crate::ui) fn label(&self) -> Option<&'static str> {
        let (_, stop) = self.listener.as_ref()?;
        (!stop.load(Ordering::Relaxed)).then_some(if self.activated {
            "listening…"
        } else {
            "wake mic"
        })
    }
}

impl Drop for Wake {
    fn drop(&mut self) {
        self.stop();
    }
}

impl MageView {
    fn wake_available(&mut self) -> bool {
        self.assist.is_none()
            && self.settings_page.is_none()
            && self.picker.is_none()
            && self.voice.assistant.is_none()
            && !self.voice.busy()
    }

    pub(super) fn monitor_wake(
        &mut self,
        requested: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wanted = requested.filter(|_| self.wake_available());
        if let Some((current, _)) = &self.assist_wake.listener {
            if wanted.as_ref() != Some(current) {
                self.assist_wake.stop();
            }
            return;
        }
        let Some(word) = wanted else {
            self.assist_wake.retry = None;
            return;
        };
        if self.assist_wake.retry.is_some_and(|t| Instant::now() < t) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.assist_wake.listener = Some((word.clone(), stop.clone()));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let cancel = stop.clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            let worker = cx.background_executor().spawn(async move {
                let result = crate::voice::listen_for_assist(&word, &cancel, || {
                    let _ = tx.send(());
                });
                let profile = crate::assist::profile_status();
                if profile.paused || profile.recording == "recording" || phrase() != Some(word) {
                    cancel.store(true, Ordering::Relaxed);
                }
                result
            });
            if rx.await.is_ok() && !stop.load(Ordering::Relaxed) {
                let _ = this.update(cx, |this, cx| {
                    this.assist_wake.activated = true;
                    cx.notify();
                });
            }
            let result = worker.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.assist_wake.listener = None;
                this.assist_wake.activated = false;
                cx.notify();
                if stop.load(Ordering::Relaxed) || !this.wake_available() {
                    return;
                }
                match result {
                    Ok(Some(text)) if !text.trim().is_empty() => {
                        this.open_assist(Some(text), window, cx);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if this.assist_wake.retry.is_none() {
                            this.show_toast(format!("Assist microphone: {error:#}"), true, cx);
                        }
                        this.assist_wake.retry = Some(Instant::now() + Duration::from_secs(15));
                    }
                }
            });
        })
        .detach();
    }
}
