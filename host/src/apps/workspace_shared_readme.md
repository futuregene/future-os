# Shared app components

Reusable frontend and backend helpers that belong to more than one FutureOS app
live here, in the same single workspace repository as the apps.

- From an app page or client-side asset, reference a file as
  `_shared/<path>` (for example `_shared/theme.css`); the app runtime resolves
  that prefix to this directory.
- From an app's `server.ts`, import it with a relative path such as
  `../shared/<file>.ts` (the workspace root is one level above every app
  subdirectory).

## `render-budget.js` — canvas / WebGL / 3D apps

A phone runs apps in a real WebView, so the phone itself renders every frame;
an uncapped `requestAnimationFrame` loop on a 120 Hz display can overheat it.
This dependency-free ES module provides the budget and loop used by the voxel
castle (33% → 6.4% WebView CPU, Thermal 3 → 2 on a phone):

- `detectRenderBudget()` returns `{ coarse, narrow, reducedMotion, dprCap, fps, shadowSize }`.
  Touch devices default to 30 fps / 1.3× DPR / 1024 shadows, narrow windows to
  60 fps / 1.6× / 2048, desktop to 60 fps / 2× / 4096. Every value can be
  overridden through the options argument.
- `createRenderLoop(render, { fps, idleMs, isBusy })` runs a capped rAF loop.
  It parks after `idleMs` (default 20 s) without interaction unless `isBusy()`
  is true, and pauses while the app is hidden — both `document.hidden` and
  FutureOS's `futureApp.active` / `futureapp:visibilitychange` count. Pointer,
  key, wheel, touch and resize events wake it automatically. Returns
  `{ start, stop, wake, setFps, dispose, running, active, idle }`.
- `nextPaint()` resolves after two animation frames, so a loading veil can
  paint before heavy WebGL setup starts.

Import paths:

- Bundled app (esbuild): `import { detectRenderBudget, createRenderLoop, nextPaint } from '../shared/render-budget.js';`
  (esbuild resolves the workspace `shared/` at build time and bundles it).
- Unbundled app: `./_shared/render-budget.js` from the app root, or
  `../_shared/render-budget.js` from `src/`.

## Heavy canvas / 3D app recipe

1. **Vendor and bundle.** The app CSP blocks CDNs, so put the library in the app
   (for example `vendor/three.module.min.js`) and import it locally. Keep
   editable source in the app root and `src/`; build one ESM bundle with
   esbuild (wrapper `build.sh` in the app):

   ```sh
   npx --yes esbuild app.js --bundle --format=esm --minify --target=es2020 --legal-comments=none --outfile=dist/app.js
   ```

   Link `./dist/app.js` in `index.html` with `<link rel="modulepreload" href="./dist/app.js">`
   and commit `dist/app.js` so opening the app needs no build step. Re-run
   `build.sh` after every source edit and check the bundle actually changed.
2. **Paint the loading state first.** Put the veil/status DOM directly in
   `index.html`; `await nextPaint()` before creating the renderer, between heavy
   build stages and before the first frame, then hide the veil after the first
   rendered frame. Show a readable message if WebGL fails, and handle
   `webglcontextlost` / `webglcontextrestored` by redrawing.
3. **Spend pixels by device tier.** Use `detectRenderBudget()` for DPR, frame
   rate and shadow-map size (`renderer.setPixelRatio(Math.min(devicePixelRatio, budget.dprCap))`).
   On touch, start the first frame at 1× DPR, then raise it to the cap after a
   couple of frames; stop auto-orbit after a while (~100 s) so the idle park can
   reach 0 fps. Update the budget on resize/orientationchange.
4. **Mobile controls and motion.** Keep tap targets ≥ 44 px, support drag,
   pinch/wheel zoom and keyboard, widen the camera FOV on portrait screens, and
   honour `prefers-reduced-motion` (skip intro/auto-orbit).
5. **Verify.** Run `future app check <id>`, test at ~375 px and in touch
   emulation, and confirm the committed bundle contains the latest source.
