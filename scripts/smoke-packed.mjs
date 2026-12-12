import { execFileSync } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import process from 'node:process'

const nodeBin = process.execPath
const windows = process.platform === 'win32'
const npmBin = windows ? nodeBin : 'npm'
const npmArgs = windows ? [join(dirname(nodeBin), 'node_modules', 'npm', 'bin', 'npm-cli.js')] : []
const root = process.cwd()
const existing = process.argv.includes('--existing')

function run(command, args, cwd, extraEnv = {}) {
  const batch = process.platform === 'win32' && command.endsWith('.cmd')
  execFileSync(batch ? `"${command}"` : command, args, {
    cwd,
    stdio: 'inherit',
    shell: batch,
    env: {
      ...process.env,
      ...extraEnv,
    },
  })
}

const packOutput = existing
  ? null
  : execFileSync(npmBin, [...npmArgs, 'pack', '--json'], {
      cwd: root,
      encoding: 'utf8',
    })
const [pack] = existing
  ? readdirSync(root).filter(file => file.endsWith('.tgz')).map(filename => ({ filename }))
  : JSON.parse(packOutput)
const { filename } = pack
const packedPaths = new Set(pack.files?.map(file => file.path) ?? [])

for (const requiredPath of [
  'README.md',
  'README_zh.md',
  'pi.mjs',
  'pio.mjs',
  'pix.mjs',
  'pa.mjs',
  'pu.mjs',
  'pci.mjs',
  'pil.mjs',
  'pui.mjs',
  'prun.mjs',
  'pinit.mjs',
  'pbuild.mjs',
  'pfind.mjs',
  'launcher.cjs',
  'api.mjs',
  'launcher.d.cts',
  'api.d.mts',
  'native/vendor/cli-spinners.LICENSE',
]) {
  if (!existing && !packedPaths.has(requiredPath))
    throw new Error(`Packed tarball is missing ${requiredPath}`)
}

const packedFile = join(root, filename)
const tmp = mkdtempSync(join(tmpdir(), 'pi-packed-smoke-'))

try {
  copyFileSync(packedFile, join(tmp, filename))

  run(npmBin, [...npmArgs, 'init', '-y'], tmp)
  run(npmBin, [...npmArgs, 'install', `./${filename}`], tmp)
  run(npmBin, [...npmArgs, 'install', '-D', 'typescript@5.9.3'], tmp)
  const host = `${process.platform}-${process.arch}`
  const native = process.platform === 'win32' ? 'pi-native.exe' : 'pi-native'
  const installed = join(tmp, 'node_modules', '@simon_he', 'pi')
  if (!existsSync(join(installed, 'dist', host, native)))
    throw new Error(`Packed tarball is missing the native binary for ${host}`)

  for (const bin of [
    'pi',
    'pio',
    'pix',
    'pa',
    'pu',
    'pci',
    'pil',
    'pui',
    'prun',
    'pinit',
    'pbuild',
    'pfind',
  ]) {
    const binFile = process.platform === 'win32' ? `${bin}.cmd` : bin
    run(join(tmp, 'node_modules', '.bin', binFile), ['--version'], tmp)
  }

  const nodeProject = join(tmp, 'node-project')
  mkdirSync(nodeProject)
  writeFileSync(
    join(nodeProject, 'package.json'),
    '{"name":"node-project","version":"0.0.0","workspaces":["packages/*"],"scripts":{"dev":"node -e \\"console.log(1)\\""}}\n',
  )
  writeFileSync(join(nodeProject, 'package-lock.json'), '')

  const prunBin = process.platform === 'win32' ? 'prun.cmd' : 'prun'
  run(
    join(tmp, 'node_modules', '.bin', prunBin),
    ['dev'],
    nodeProject,
    {
      CCOMMAND_NO_HISTORY: '1',
      PI_NO_AUTO_INIT: '1',
    },
  )

  for (const [name, scripts] of [
    ['app', { build: 'node check-args.cjs' }],
    ['build-tools', { test: 'node -e "process.exit(99)"' }],
  ]) {
    const workspace = join(nodeProject, 'packages', name)
    mkdirSync(workspace, { recursive: true })
    writeFileSync(join(workspace, 'package.json'), JSON.stringify({ name, scripts }))
  }
  writeFileSync(join(nodeProject, 'packages', 'app', 'check-args.cjs'), 'require(\'node:assert/strict\').deepEqual(process.argv.slice(2), [\'--args\', \'two words\'])\n')
  run(nodeBin, [join(installed, 'pfind.mjs'), 'build', '--args', 'two words'], nodeProject, {
    CCOMMAND_NO_HISTORY: '1',
    PI_NO_AUTO_INIT: '1',
  })

  run(nodeBin, [
    '--input-type=module',
    '-e',
    'const { setup } = await import(\'@simon_he/pi\'); await setup([\'--version\'], \'pi\')',
  ], tmp)

  run(nodeBin, [
    '-e',
    'const { setup } = require(\'@simon_he/pi\'); setup([\'--version\'], \'pi\').catch(() => process.exit(1))',
  ], tmp)

  writeFileSync(
    join(tmp, 'import-smoke.mts'),
    [
      'import { setup } from \'@simon_he/pi\'',
      'void setup',
      '',
    ].join('\n'),
  )

  writeFileSync(
    join(tmp, 'require-smoke.cts'),
    [
      'import pi = require(\'@simon_he/pi\')',
      'void pi.setup',
      '',
    ].join('\n'),
  )

  const tscBin = process.platform === 'win32' ? 'tsc.cmd' : 'tsc'
  run(join(tmp, 'node_modules', '.bin', tscBin), [
    '--module',
    'nodenext',
    '--moduleResolution',
    'nodenext',
    '--target',
    'ES2022',
    '--noEmit',
    'import-smoke.mts',
    'require-smoke.cts',
  ], tmp)
}
finally {
  rmSync(tmp, { recursive: true, force: true })
  if (!existing)
    rmSync(packedFile, { force: true })
}
