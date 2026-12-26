// Run with Node, a compiled Linux MAGE and a trusted checkout of the pinned OpenSky revision.
const assert = require('node:assert/strict');
const { execFileSync, spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const binary = fs.realpathSync(process.argv[2]);
const upstream = fs.realpathSync(process.argv[3]);
assert.equal(execFileSync('git', ['-C', upstream, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).trim(),
  'dc0c17b3a07a682ae73b0eb2f984e7d8d613e21b');
const { local } = require(path.join(upstream, 'app/commands.js'));
const { numberCommand } = require(path.join(upstream, 'app/controls/numbers.js'));
const rows = Object.values(require(path.join(upstream, 'app/phrases.json')));
const phrases = rows.flatMap(row => ['up', 'down', 'calculator', 'browser'].flatMap(key => row[key]));
const shortcuts = fs.readFileSync(path.join(__dirname, '../src/assist/fixtures/opensky-shortcuts.txt'), 'utf8')
  .split('\n').filter(line => line && !line.startsWith('#')).map(line => line.split('|')[0]);
assert.deepEqual([rows.length, phrases.length, shortcuts.length], [67, 404, 40]);
const positives = [
  ...phrases, ...shortcuts,
  ...shortcuts.map(s => `Please ${s.toUpperCase()}!`),
  ...['up', 'down'].flatMap(dir => ['1', '10', '600'].map(n => `scroll ${dir} ${n}`)),
  ...['left', 'right', 'enter', 'shift+tab', 'ctrl+a'].map(key => `press ${key}`),
  'please press .', 'please press primary+.', 'please press ctrl + .',
  'hey, open sky, please, could you press .', 'please press ., please',
];
const negatives = [
  ...shortcuts.map(s => `${s} then erase the form`),
  ...['+delete', 'ctrl++a', 'ctrl+enter+', 'ctrl+alt+delete now'].map(key => `press ${key}`),
];
const inputs = [...positives, ...negatives];
const home = fs.mkdtempSync(path.join(os.tmpdir(), 'mage-upstream-'));
try {
  fs.writeFileSync(path.join(home, 'config.toml'), '[desktop]\nenabled=true\nbackend="assist"\n');
  const result = spawnSync(binary, ['assist', '--json'], {
    cwd: home, env: { HOME: home, MAGE_CONFIG_DIR: home, MAGE_DATA_DIR: home, MAGE_ASSIST_LANGUAGE: 'auto' },
    input: inputs.map(s => `dry run ${s}\n`).join(''), encoding: 'utf8', timeout: 60000,
  });
  assert.ifError(result.error);
  assert.equal(result.status, 1, result.stderr);
  const events = result.stdout.trim().split('\n').map(line => JSON.parse(line))
    .filter(event => ['done', 'error'].includes(event.type));
  assert.equal(events.length, inputs.length);
  const failures = [];
  inputs.forEach((text, i) => {
    const ref = local(text, 'auto', 'linux');
    const { type, message } = events[i];
    const accepted = i < positives.length;
    if (Boolean(ref) !== accepted || (type === 'done') !== accepted) {
      failures.push({ text, ref, type, message });
    } else if (accepted) {
      const expected = {
        press: `Press { text: "${ref.text}" }`,
        scroll: `Scroll { x: None, y: None, delta: ${ref.dy} }`,
        open: `Activate "${ref.text}" via `,
      }[ref.action];
      if (!expected || !message.startsWith(`Dry run only: ${expected}`)) failures.push({ text, ref, message });
    }
  });
  assert.equal(failures.length, 0, JSON.stringify(failures.slice(0, 6)));
  console.log(`PASS: OpenSky local() and compiled MAGE agreed on ${positives.length} previews and ${negatives.length} refusals`);

  // With no active map, a parsed selection must ask for one, not look for a
  // control by name. The GTK fixture checks a selection with a live map.
  const choices = Array.from({ length: 48 }, (_, i) => i + 1)
    .flatMap(n => [`click ${n}`, `点击编号${n}`, `點擊編號 ${n}`]);
  choices.push('click number twenty-one, please.', 'click forty-eight', '点击编号二十一。', '點擊編號四十八！');
  const invalid = [
    'click 0', 'click 01', 'click 49', 'click forty nine', 'click one now', 'click +2',
    'click 1.5', 'click number', '点击编号零', '點擊編號四十九', '点击编号二再滚动',
  ];
  const requests = [...choices, ...invalid];
  const numbers = spawnSync(binary, ['assist', '--lines'], {
    cwd: home, env: { HOME: home, MAGE_CONFIG_DIR: home, MAGE_DATA_DIR: home, MAGE_ASSIST_LANGUAGE: 'auto' },
    input: requests.join('\n') + '\n', encoding: 'utf8', timeout: 60000,
  });
  assert.ifError(numbers.error);
  assert.equal(numbers.status, 1, numbers.stderr);
  assert.equal(numbers.stdout, '');
  const errors = numbers.stderr.trim().split('\n');
  assert.equal(errors.length, requests.length);
  requests.forEach((text, i) => {
    const ref = numberCommand(text, false, 'auto');
    assert.ok(Number.isInteger(ref), text);
    assert.equal(ref > 0, i < choices.length, text);
    assert.match(errors[i], ref === 0 ? /Invalid selection\./ : /Request show numbers first\./, text);
  });
  console.log(`PASS: OpenSky numberCommand() and MAGE recognized ${choices.length} unbound picks and ${invalid.length} invalid selections`);
} finally {
  fs.rmSync(home, { recursive: true });
}
