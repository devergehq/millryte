// A module of Nuxt that writes down which packages are in a dashboard: scripts/build-tools.sh names it in the settings of the
// build's own home folder, so the tool's repository knows nothing of it. It changes nothing in the pages.
//
// The lock file is no answer: it lists several hundred packages, and most of them only take part in the build.
import { existsSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

const HERE = 'node_modules/'
// Small pieces that the build tools put in themselves.
const TOOLS = [[/^\0?vite\//, 'vite'], [/^\0rolldown\//, 'rolldown'], [/^\0plugin-vue:/, '@vitejs/plugin-vue'], [/^\0commonjs/, 'rolldown']]

// A package can have others packed into its own files. Then nothing of them is installed, and only the file's source map names them.
function packedInto(file) {
  if (!existsSync(file + '.map')) return []
  return (JSON.parse(readFileSync(file + '.map', 'utf8')).sources ?? []).filter(s => s?.includes(HERE)).map((s) => {
    const [a, b] = s.slice(s.lastIndexOf(HERE) + HERE.length).split('/')
    const name = a.startsWith('@') ? `${a}/${b}` : a
    // Where pnpm put it says the version, too.
    const at = `.pnpm/${name.replace('/', '+')}@`
    const version = s.includes(at) ? s.slice(s.lastIndexOf(at) + at.length).split(/[/_(]/)[0] : ''
    return { name, version }
  })
}

export default function (_options, nuxt) {
  const packages = new Set()
  const unknown = new Set()
  const packed = new Map()
  const add = (id) => {
    const tool = TOOLS.find(([is]) => is.test(id))
    if (tool) return packages.add(realpathSync(join(nuxt.options.rootDir, HERE, '.pnpm', HERE, tool[1])))
    const path = id.replace(/^\0/, '').split('?')[0]
    const at = path.lastIndexOf(HERE)
    // The dashboard's own files, and what Nuxt makes from them.
    if (at < 0 || /^virtual:nuxt:/.test(path)) return path.startsWith('/') || path.startsWith('virtual:nuxt:') || !id.startsWith('\0') || unknown.add(id)
    const name = path.slice(at + HERE.length).split('/')
    const folder = path.slice(0, at + HERE.length) + name.slice(0, name[0].startsWith('@') ? 2 : 1).join('/')
    // The files of a font are named from another folder.
    const pnpm = folder.indexOf(HERE + '.pnpm/')
    packages.add(realpathSync(pnpm < 0 ? folder : join(nuxt.options.rootDir, folder.slice(pnpm))))
    for (const p of packedInto(path)) packed.set(`${p.name}@${p.version}`, p)
  }
  const plugin = {
    name: 'packages-in-the-pages',
    generateBundle(_out, bundle) {
      for (const file of Object.values(bundle)) {
        if (file.type === 'asset') (file.originalFileNames ?? []).forEach(add)
        // Without those of which nothing is left.
        else for (const [id, module] of Object.entries(file.modules)) if (module.renderedLength > 0) add(id)
      }
      for (const id of this.getModuleIds()) if (id.split('?')[0].endsWith('.css')) add(id)
      writeFileSync(process.env.MILLRYTE_PACKAGES, JSON.stringify({ packages: [...packages].sort(), unknown: [...unknown].sort(), packed: [...packed.keys()].sort().map(k => packed.get(k)) }))
    },
  }
  nuxt.hook('vite:extendConfig', (config, { isClient }) => { if (isClient) config.plugins.push(plugin) })
}
