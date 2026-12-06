/// <reference types="vitest/config" />
import { readFileSync } from 'node:fs'
import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'

/**
 * The build of the browser UI.
 *
 * The built app is served by `fbtt-server` itself, beside the API and on the API's own origin, so a
 * served page and an API call are the same host and no CORS is involved. That is also why nothing here
 * rewrites the paths it emits: `fbtt-server` serves `/`, `/favicon.png` and `/assets/{*path}` and
 * nothing else, so the default absolute `/assets/` is what the router answers.
 *
 * The dev server is the one place that needs a proxy: it runs on its own port, and the API it talks to
 * is a `featherbittorrent serve` started beside it. `8090` is that server's default bind. The front
 * end routes with the URL hash, so no history fallback is configured in either place.
 *
 * The header must say which featherbittorrent this is, and `GET /session` cannot say it: that
 * answer carries the engine library's version. So the workspace version is read out of the root
 * `Cargo.toml` at build time - a regex over the `[workspace.package]` section, no TOML dependency -
 * and handed to the app as `__APP_VERSION__` through Vite's `define`, typed in
 * `src/app-version.d.ts`.
 */

/** The `version` under `[workspace.package]` in the workspace root's `Cargo.toml`. Other `version` assignments live further down that file, so the search starts at the section header. */
function workspaceVersion(): string {
  const manifest = readFileSync(new URL('../Cargo.toml', import.meta.url), 'utf8')
  const match = manifest
    .slice(manifest.indexOf('[workspace.package]'))
    .match(/^version = "([^"]+)"/m)
  if (match === null || match[1] === undefined) {
    throw new Error('no version line in the [workspace.package] section of the root Cargo.toml')
  }
  return match[1]
}

export default defineConfig({
  define: {
    __APP_VERSION__: JSON.stringify(workspaceVersion()),
  },
  plugins: [react(), tailwindcss()],
  server: {
    proxy: {
      '/api': 'http://127.0.0.1:8090',
    },
  },
  /**
   * The settings vitest reads from this file, behind `npm run coverage` (vitest run --coverage):
   * the line coverage of the page's own code, reported as a terminal summary, the JSON summary
   * `dev/coverage.sh --web` reads, and an HTML report under `web/coverage`. The coverage folder is
   * generated, so it is gitignored, and lint and typecheck stay away from it.
   *
   * What is excluded and why: the `*.test.*` files are the tests themselves; `player/testing.ts`
   * and `dialog-shim.ts` are test helpers and fakes that only the tests import; `*.d.ts` are type
   * declarations with no runtime of their own; `api/schema.ts` is generated from `openapi.json` by
   * `npm run gen:api`; `main.tsx` is the entry that mounts the app; and `desktop/index.ts` is a
   * pure re-export barrel that only the entry's dynamic import reaches, so no test loads it and it
   * would count as uncovered for code that is only a list of re-exports.
   */
  test: {
    coverage: {
      provider: 'v8',
      reporter: ['text-summary', 'json-summary', 'html'],
      reportsDirectory: 'coverage',
      include: ['src/**/*.{ts,tsx}'],
      exclude: [
        'src/**/*.test.{ts,tsx}',
        'src/player/testing.ts',
        'src/dialog-shim.ts',
        'src/**/*.d.ts',
        'src/api/schema.ts',
        'src/main.tsx',
        'src/desktop/index.ts',
      ],
    },
  },
})
