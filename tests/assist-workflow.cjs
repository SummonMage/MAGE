// node tests/assist-workflow.cjs ../opensky [target/debug/mage]
// Keep both stores isolated. Never execute a workflow on the desktop.
const assert = require('node:assert/strict')
const { spawnSync } = require('node:child_process')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { workflow } = require(path.resolve(process.argv[2] || '../opensky', 'app/workflows.js'))
const mage = process.argv[3] && path.resolve(process.argv[3])
const home = fs.mkdtempSync(path.join(os.tmpdir(), 'mage-workflow-'))
const directory = fs.mkdtempSync(path.join(home, 'opensky-'))
const secret = 'private_fixture_value'
async function check(line, expected, voice = false) {
  const options = { directory, voice }
  if (expected) assert.equal(await workflow(line, options), expected)
  else await assert.rejects(workflow(line, options), error => !error.message.includes(secret))
  if (!mage) return
  const result = spawnSync(mage, ['assist', '--control', '--json', line], {
    cwd: home, encoding: 'utf8', timeout: 10000,
    env: { HOME: home, MAGE_CONFIG_DIR: home, MAGE_DATA_DIR: home },
  })
  if (result.error) throw result.error
  assert.equal(result.status, expected ? 0 : 1, line)
  assert.ok(!(result.stdout + result.stderr).includes(secret))
  if (expected) assert.ok(result.stdout.includes(expected))
}
async function main() {
  fs.writeFileSync(path.join(home, 'config.toml'), '[desktop]\nenabled=true\nbackend="assist"\n')
  const save = 'save workflow Memo ["type {{word}}"]'
  await check(save, 'Saved memo · word')
  await check(save)
  for (const suffix of ['', ' please', ',  PLEASE', ',\tplease。']) {
    await check(`list workflows${suffix}`, 'memo', true)
  }
  await check('Hey, Open Sky, please, could you list workflows, please', 'memo', true)
  for (const line of ['list workflow', 'list workflows,please', 'list workflows other',
    'save workflows other ["wait"]', 'delete workflows memo', 'run workflows memo']) {
    await check(line)
  }
  await check(`save workflow bad ["type ${secret}"]`)
  await check('save workflow empty []')
  await check('save workflow unsafe ["press {{key}}"]')
  await check('run workflow memo')
  await check(`run workflow memo {"other":"${secret}"}`)
  await check('delete workflow memo', 'Deleted memo')
  await check('save workflow ordered ["click {{ordered}}","type {{body}}","expect {{ordered}}"]',
    'Saved ordered · ordered · body')
  await check('delete workflow ordered', 'Deleted ordered')
  await check('list workflows', 'No saved workflows')
  console.log(`OpenSky workflow()${mage ? ' and MAGE' : ''}: validation, privacy and parsing passed.`)
}
main().finally(() => {
  fs.rmSync(home, { recursive: true, force: true })
})
