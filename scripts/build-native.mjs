import { execFileSync } from 'node:child_process'
import { copyFileSync, mkdirSync } from 'node:fs'
import { join } from 'node:path'
import process from 'node:process'

const name = process.platform === 'win32' ? 'pi-native.exe' : 'pi-native'
const cargo = process.env.CARGO || 'cargo'
const metadata = JSON.parse(execFileSync(cargo, ['metadata', '--locked', '--no-deps', '--format-version', '1'], { encoding: 'utf8' }))
execFileSync(cargo, ['build', '--release', '--locked'], { stdio: 'inherit' })
const dest = join('dist', `${process.platform}-${process.arch}`)
mkdirSync(dest, { recursive: true })
copyFileSync(join(metadata.target_directory, process.env.CARGO_BUILD_TARGET || '', 'release', name), join(dest, name))
