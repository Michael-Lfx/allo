// CommonJS uses NODE_PATH. ESM needs a fallback for bare package imports.
import { registerHooks } from 'node:module'
import { delimiter, join } from 'node:path'
import { pathToFileURL } from 'node:url'

const parents = process.env.NODE_PATH.split(delimiter).map(dir =>
  pathToFileURL(join(dir, '..', 'flowy.mjs')).href)
registerHooks({
  resolve(specifier, context, nextResolve) {
    try {
      return nextResolve(specifier, context)
    } catch (error) {
      if (error.code !== 'ERR_MODULE_NOT_FOUND' || !/^[@a-zA-Z0-9_]/.test(specifier)) throw error
      for (const parentURL of parents) {
        try {
          return nextResolve(specifier, { ...context, parentURL })
        } catch (fallback) {
          if (fallback.code !== 'ERR_MODULE_NOT_FOUND') throw fallback
        }
      }
      throw error
    }
  }
})
