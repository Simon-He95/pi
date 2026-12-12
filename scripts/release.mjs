import { execFileSync } from 'node:child_process'
import { mkdtempSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import process from 'node:process'

const sha = execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim()
const [run] = JSON.parse(execFileSync('gh', [
  'run',
  'list',
  '--workflow',
  'ci.yml',
  '--branch',
  'main',
  '--event',
  'push',
  '--commit',
  sha,
  '--limit',
  '1',
  '--json',
  'databaseId,conclusion',
], { encoding: 'utf8' }))
if (run?.conclusion !== 'success')
  throw new Error('Wait for CI on main to pass for the checked-out commit before publishing.')

const dir = mkdtempSync(join(tmpdir(), 'pi-release-'))
try {
  execFileSync('gh', ['run', 'download', String(run.databaseId), '--name', 'npm-package', '--dir', dir], { stdio: 'inherit' })
  const [tarball, ...extra] = readdirSync(dir).filter(file => file.endsWith('.tgz'))
  if (!tarball || extra.length)
    throw new Error('CI must provide exactly one npm tarball.')

  if (!/^simon_he-pi-[\w.-]+\.tgz$/.test(tarball))
    throw new Error('Unexpected npm tarball name.')
  const windows = process.platform === 'win32'
  const npm = windows ? process.execPath : 'npm'
  const args = windows ? [join(dirname(process.execPath), 'node_modules', 'npm', 'bin', 'npm-cli.js')] : []
  args.push('publish', `./${tarball}`, '--access', 'public')
  execFileSync(npm, args, {
    cwd: dir,
    stdio: 'inherit',
  })
}
finally {
  rmSync(dir, { recursive: true, force: true })
}
