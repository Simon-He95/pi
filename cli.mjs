#!/usr/bin/env node
import process from 'node:process'
import { setup } from './launcher.cjs'

function onInterrupt() {}
process.on('SIGINT', onInterrupt)
try {
  await setup()
}
catch (error) {
  console.error(`[pi] ${error.message}`)
  process.exitCode = 1
}
finally {
  process.off('SIGINT', onInterrupt)
}
