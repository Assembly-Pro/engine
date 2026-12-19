# Asset library

Openly licensed lighting environments (HDRIs), textures and 3D models that Chat (or the user, through
the same commands) can search and import. Code: `crates/engine/src/asset_library.rs`; tests:
`crates/engine/src/asset_library_tests.rs` (offline, fixture catalog). Fonts are a separate library
(the bundled fonts, `docs/graphics.md`).

## Commands

| Command | Params | Result |
|---|---|---|
| `assets.search` | `kind`: `hdri` / `texture` / `model`; `query` (words, empty = most popular); `limit` (8, max 50); `source` (`polyhaven` / `ambientcg`, optional); `refresh` (reload the catalog) | `results`: `{id, name, kind, source, license, author, preview, resolution, bytes, imported}`; `credit` (show it with the results); `warnings` when one source failed |
| `assets.import` | `id` or `ids` (1 to 16, from a search); `resolution` `1k` (default) / `2k` / `4k`; `into` (an existing folder inside the approved import folders) | `folder`; `assets`: `{id, name, kind, license, author, source, sourceUrl, attribution, main, files: {role: path}, cached}` |

Both are queries (no project change, no undo step). Roles: `environment` (HDRI), `color`, `normal`,
`roughness`, `ao`, `displacement`, `metalness`, `opacity` (texture maps), `model` and `model-file`
(a glTF and the files it references). `main` is the file to use first: the HDRI, the colour map, the
glTF.

Using the result:

- 3D scene: `scene3d.add {"code": ..., "assets": <folder>}` and load files by name
  (`new HDRLoader().loadAsync('studio_small_09_1k.hdr')`, `TextureLoader`, `loadGLTF`). The guide
  (`scene3d.guide`) tells Chat this.
- Timeline: `file.import {"paths": [<main>]}` then `timeline.place` puts a texture on the timeline as a
  still.

Example (the test `chat_finds_and_places_an_hdri_and_a_texture`):

```
assets.search {"kind": "hdri", "query": "studio softbox"}   -> polyhaven:studio_small_09
assets.search {"kind": "texture", "query": "planks"}        -> polyhaven:brown_planks_03
assets.import {"ids": ["polyhaven:studio_small_09", "polyhaven:brown_planks_03"]}
  -> folder <project>/Assets, main studio_small_09_1k.hdr and brown_planks_03_diff_1k.jpg
scene3d.add {"code": "...HDRLoader().loadAsync('studio_small_09_1k.hdr')...", "assets": "<project>/Assets"}
file.import {"paths": ["<project>/Assets/brown_planks_03_diff_1k.jpg"]}; timeline.place {"item": ...}
```

## Sources and licences (checked 2026-11-19)

| Source | Kinds | Asset licence | API terms that apply |
|---|---|---|---|
| Poly Haven, `api.polyhaven.com` (`/assets?type=`, `/info/<slug>`, `/files/<slug>`) | HDRIs, textures, models | CC0 1.0 (polyhaven.com/license: no credit needed, redistribution allowed) | API ToS (github.com/Poly-Haven/Public-API ToS.md): free, commercial use allowed, no key. Every request must carry a User-Agent naming the software (`AssemblyPro-AssetLibrary/<version>`). Where live API results are shown to users, say they come from Poly Haven ("Powered by Poly Haven"; must not imply endorsement): the `credit` field. Downloaded assets need no credit. Do not disrupt the API. |
| ambientCG, `ambientcg.com/api/v3/assets` | textures (`type=material`) | CC0 1.0 (docs.ambientcg.com/license: commercial use, raw files in products, credit optional) | No written API terms found; GET only, no token needed. The docs warn the API is run by one person and may not be enterprise-stable: search falls back to Poly Haven alone with a warning. |

Every import still records licence and author: `<slug>.asset.json` (the manifest: id, source, page,
author, `CC0-1.0`, licence URL, a credit sentence, resolution, download time, every file with its URL,
size and sha256) and `<slug>.attribution` (the same `key: value` sidecar format as the bundled fonts)
sit next to the files.

## Cache and safety

- Cache folder: `Services::asset_library_dir` (native: `<per-user Assembly Pro folder>/Asset Library`,
  for example `~/Library/Application Support/Assembly Pro/Asset Library`). `catalogs/` holds Poly
  Haven's per-kind list (about 1 MB each, refreshed after 7 days; a failed refresh uses the old copy),
  `blobs/<sha256>` every downloaded file once, `manifests/<source>/<slug>-<res>.json` each import.
  Importing again, or into another project, needs no network. Nothing ships in the repository.
- Imports are copied (not linked) to `<project folder>/Assets/`, because a 3D scene may not use a
  folder under `~/Library` or AppData as its assets folder (`Scene3d::check`), and so the project
  carries its assets. An unsaved project needs `into`.
- Network goes through `Services::http_get` (native: ureq with rustls and the platform's root
  certificates). The web host has none yet, so the library is desktop only.
- Files are downloaded only from `dl.polyhaven.org` and `ambientcg.com` over https; sizes must match
  the catalog; at most 512 MB per file and `4k` resolution; ids are `source:slug` with a plain slug;
  every relative path is checked (no `..`, no hidden names, at most 3 parts); zip entries are
  flattened and only texture maps are kept (no NormalDX, previews or material files).

## Brand kit (design only, not built)

A user's logos, colours and brand fonts reach Chat through the same two commands, as a third,
local source `brand`:

- Storage: one folder per kit, `<per-user Assembly Pro folder>/Brand Kits/<kit>/` (and optionally
  `<project folder>/Brand Kit/`, which wins), holding the files and a `brand.json`:
  `{"version": 1, "name": "Northwind", "colors": [{"name": "Navy", "hex": "#0B1F3A", "role": "primary"}],
  "logos": [{"file": "logo-light.svg", "variant": "light"}, {"file": "mark.png", "variant": "mark"}],
  "fonts": ["Montserrat"]}`. Files are the user's own: licence `user-supplied`, no network.
- `assets.search {"kind": "logo" | "color" | "brand", "query"?}`: searches the kits with the same row
  shape (`id` `brand:<kit>/<file>`, `license` `user-supplied`, `preview` a local path). Colours come
  back inline (`hex`, `role`), so nothing is imported for them; Chat passes the hex to the graphics
  commands. `kind: "brand"` returns the whole kit (colours, logos, fonts) in one call.
- `assets.import {"id": "brand:<kit>/<file>"}`: copies the logo into the project's `Assets/` exactly
  like a library asset (manifest and sidecar included), so `file.import`, graphics and 3D scenes
  use it the same way.
- Setting up a kit: a `brand.set` command (or the user's drop of files plus a few questions in
  Chat) writes `brand.json`; per the deterministic-plumbing rule, Chat asks and the answers become
  visible fields of the kit, never hidden state.

## Left

- Downloads run inside the command and block the caller until done (1k files are 1-10 MB; 4k ambientCG
  zips are about 80 MB): a background job with progress belongs with the app's import UI.
- No browse UI yet. When one shows live Poly Haven results, it must show the Poly Haven credit.
- Poly Haven's md5 checksums are not verified (sizes are; the engine has no md5 crate).
- Web host: no `http_get` yet.
- The assistant action catalog (outer repo `docs/assistant-action-tree/catalog.json`, the
  `assistant_kinds.rs` it generates) does not classify the two commands yet; suggested kinds:
  `assets.search` look, `assets.import` change.
- Brand kit (above).
