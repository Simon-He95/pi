import { execFileSync } from 'node:child_process'
import { mkdtempSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import process from 'node:process'

const options = process.argv.slice(2)
if (options.length > 1 || (options.length === 1 && options[0] !== '--dry-run'))
  throw new Error('Usage: pnpm release [--dry-run]')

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
  'databaseId,status,conclusion',
], { encoding: 'utf8' }))
if (!run)
  throw new Error(`No main-branch CI run exists for ${sha.slice(0, 8)}. Check out the merged commit before publishing.`)
if (run.conclusion !== 'success')
  throw new Error(`Main-branch CI for ${sha.slice(0, 8)} is ${run.conclusion || run.status}. Publishing requires a successful run.`)

const { version } = JSON.parse(execFileSync('git', ['show', `${sha}:package.json`], { encoding: 'utf8' }))

const dir = mkdtempSync(join(tmpdir(), 'pi-release-'))
try {
  execFileSync('gh', ['run', 'download', String(run.databaseId), '--name', 'npm-package', '--dir', dir], { stdio: 'inherit' })
  const [tarball, ...extra] = readdirSync(dir).filter(file => file.endsWith('.tgz'))
  if (!tarball || extra.length)
    throw new Error('CI must provide exactly one npm tarball.')

  if (tarball !== `simon_he-pi-${version}.tgz`)
    throw new Error(`Expected the npm tarball for version ${version}, got ${tarball}.`)
  const windows = process.platform === 'win32'
  const npm = windows ? process.execPath : 'npm'
  const args = windows ? [join(dirname(process.execPath), 'node_modules', 'npm', 'bin', 'npm-cli.js')] : []
  args.push('publish', `./${tarball}`, '--access', 'public', ...options)
  execFileSync(npm, args, {
    cwd: dir,
    stdio: 'inherit',
  })
}
finally {
  rmSync(dir, { recursive: true, force: true })
}
