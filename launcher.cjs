const { spawn } = require('node:child_process')
const { existsSync } = require('node:fs')
const { constants } = require('node:os')
const { basename, join } = require('node:path')
const process = require('node:process')

function setup(argv = process.argv.slice(2), command = basename(process.argv[1] || 'pi').replace(/(?:\.(?:[cm]?js|exe|cmd|ps1|bat))+$/gi, '')) {
  const platform = `${process.platform}-${process.arch}`
  const name = process.platform === 'win32' ? 'pi-native.exe' : 'pi-native'
  const executable = join(__dirname, 'dist', platform, name)
  if (!existsSync(executable))
    return Promise.reject(new Error(`PI native binary is missing for ${platform}. In a source checkout, run pnpm build.`))

  return new Promise((resolve, reject) => {
    const child = spawn(executable, [command, ...argv], { stdio: 'inherit' })
    child.once('error', reject)
    child.once('exit', (code, signal) => {
      process.exitCode = code ?? (128 + (constants.signals[signal] || 0))
      resolve()
    })
  })
}

module.exports = { setup }
