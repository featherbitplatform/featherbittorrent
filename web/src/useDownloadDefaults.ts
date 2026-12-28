import { useEffect, useState } from 'react'
import type { RefObject } from 'react'
import type { Api } from './api/client'

/** How long a screen waits for settings before using the first root and today's defaults. */
export const SETTINGS_WAIT_MS = 3000

export interface DownloadDefaults {
  client: Api | null
  dir: string | undefined
}

/**
 * Ask for the downloads defaults with the same timeout and fallback as AddTorrent. When `onPaused` is
 * supplied, a server-provided pause choice is applied only if the person has not touched that switch.
 */
export function useDownloadDefaults(
  client: Api | null,
  pausedTouched?: RefObject<boolean>,
  onPaused?: (paused: boolean) => void,
): DownloadDefaults | null {
  const [defaults, setDefaults] = useState<DownloadDefaults | null>(null)

  useEffect(() => {
    if (client === null) return
    let cancelled = false
    let gaveUp = false
    const timer = setTimeout(() => {
      gaveUp = true
      setDefaults({ client, dir: undefined })
    }, SETTINGS_WAIT_MS)
    const ask = async (): Promise<void> => {
      let dir: string | undefined
      let paused: boolean | undefined
      try {
        const downloads = (await client.settings())?.downloads
        if (typeof downloads?.default_dir === 'string' && downloads.default_dir !== '') dir = downloads.default_dir
        if (typeof downloads?.start_paused === 'boolean') paused = downloads.start_paused
      } catch {
        // Today's defaults.
      }
      clearTimeout(timer)
      if (cancelled) return
      if (paused !== undefined && onPaused !== undefined && !pausedTouched?.current) onPaused(paused)
      if (!gaveUp) setDefaults({ client, dir })
    }
    void ask()
    return () => {
      cancelled = true
      clearTimeout(timer)
    }
  }, [client, pausedTouched, onPaused])

  return defaults
}
