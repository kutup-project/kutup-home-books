# Vendored: foliate-js

[foliate-js](https://github.com/johnfactotum/foliate-js) (MIT, `LICENSE` in this folder), copied
from commit `78914ae` (2026-05-01). The code is unmodified: every `*.js` file and everything under
`vendor/` is byte-identical to that commit. The only files added here are this note and the
licence texts listed below, which upstream does not ship next to its bundles.

foliate-js bundles three other projects under `vendor/`. Versions are the ones in foliate-js's
`package-lock.json` at that commit (for PDF.js also the `pdfjsVersion` in the bundle's header).

| Component | Version | Licence | Files | Licence text |
|---|---|---|---|---|
| foliate-js | commit `78914ae` | MIT | `*.js` | `LICENSE` |
| [zip.js](https://github.com/gildas-lormeau/zip.js) (`@zip.js/zip.js`) | 2.8.22 | BSD-3-Clause | `vendor/zip.js` | `vendor/LICENSE.zip.js.txt` (added) |
| [fflate](https://github.com/101arrowz/fflate) | 0.8.2 | MIT | `vendor/fflate.js` | `vendor/LICENSE.fflate.txt` (added) |
| [PDF.js](https://github.com/mozilla/pdf.js) (`pdfjs-dist`) | 5.5.207 | Apache-2.0 | `vendor/pdfjs/pdf.mjs`, `pdf.worker.mjs`, their `.map` files, `*.css` | `vendor/pdfjs/LICENSE` (added) |
| Adobe CMap resources (with PDF.js) | as in pdfjs-dist 5.5.207 | BSD-3-Clause | `vendor/pdfjs/cmaps/*.bcmap` | `vendor/pdfjs/cmaps/LICENSE` |
| Foxit fonts (with PDF.js) | as in pdfjs-dist 5.5.207 | BSD-3-Clause | `vendor/pdfjs/standard_fonts/Foxit*.pfb` | `vendor/pdfjs/standard_fonts/LICENSE_FOXIT` |
| Liberation Sans fonts (with PDF.js) | as in pdfjs-dist 5.5.207 | OFL-1.1 | `vendor/pdfjs/standard_fonts/LiberationSans-*.ttf` | `vendor/pdfjs/standard_fonts/LICENSE_LIBERATION` |

The added licence texts are the `LICENSE` files of the upstream repositories at the tags of those
versions (`v2.8.22`, `v0.8.2`, `v5.5.207`).

## Updating

1. Copy the top-level `*.js`, `vendor/` and `LICENSE` from the new foliate-js commit.
2. Put the three added licence files back (or fetch them again for the new versions in
   foliate-js's `package-lock.json`) and update the commit and the table above.
3. Do not edit the copied files; changes belong upstream or in `web/src`.
