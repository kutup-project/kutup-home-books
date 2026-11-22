// Prints the licence texts of the frontend packages that end up in web/dist.
//
//   pnpm -C web licenses list --prod --json | node scripts/frontend-licenses.mjs [EXTRA_PACKAGE_DIR...]
//
// stdin: pnpm's JSON (licence -> packages, each with the folders it is installed in).
// EXTRA_PACKAGE_DIR: packages that are not production dependencies but leave code in the build
// (tailwindcss: its base styles are part of the generated CSS).
// Called by scripts/third-party-licenses.sh.
import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'

const LICENCE_FILE = /^(licen[cs]e|copying|notice|ofl)([-._].*)?$/i

function licenceTexts(dir) {
  return readdirSync(dir)
    .filter((f) => LICENCE_FILE.test(f))
    .sort()
    .map((f) => ({ file: f, text: readFileSync(join(dir, f), 'utf8').replace(/\r\n/g, '\n').trim() }))
}

const packages = []
const listed = JSON.parse(readFileSync(0, 'utf8'))
for (const [licence, items] of Object.entries(listed)) {
  for (const p of items) {
    packages.push({ name: p.name, versions: p.versions, licence, author: p.author ?? '', homepage: p.homepage ?? '', dir: p.paths[0] })
  }
}
for (const dir of process.argv.slice(2)) {
  const pkg = JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8'))
  const author = typeof pkg.author === 'string' ? pkg.author : (pkg.author?.name ?? '')
  packages.push({ name: pkg.name, versions: [pkg.version], licence: pkg.license, author, homepage: pkg.homepage ?? '', dir })
}
packages.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))

const out = []
out.push(`${packages.length} packages:\n`)
for (const p of packages) out.push(`  ${p.name} ${p.versions.join(', ')} (${p.licence})`)
out.push('')
let missing = 0
for (const p of packages) {
  out.push('-'.repeat(78))
  out.push(`${p.name} ${p.versions.join(', ')}`)
  out.push(`Licence: ${p.licence}`)
  if (p.author) out.push(`Author: ${p.author}`)
  if (p.homepage) out.push(p.homepage)
  out.push('')
  const texts = licenceTexts(p.dir)
  if (texts.length === 0) {
    missing += 1
    out.push(`(The package ships no licence file; it declares "${p.licence}" in its package.json.)`)
  }
  for (const t of texts) out.push(t.text, '')
}
process.stdout.write(out.join('\n') + '\n')
if (missing > 0) process.stderr.write(`note: ${missing} package(s) without a licence file\n`)
