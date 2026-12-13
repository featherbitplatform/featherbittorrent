/**
 * The header: who this page is, whether its server is answering, and what is moving.
 *
 * The shape is the Torrents prototype's header strip: the mark and the word with featherbittorrent's
 * own version in mono beside them - the version baked into this bundle at build time from the
 * workspace `Cargo.toml`, with the engine library's version the server reports tucked into that
 * text's tooltip - a bordered pill that says whether the link is up (the connection cyan) or counts
 * down the pause the refresh loop is waiting out in error red, and once the pause is spent says
 * `Reconnecting...` while the retry itself runs, so the pill is never a number frozen mid-second,
 * the total rates summed over every row with the arrows muted and the numbers strong the way the
 * terminal states them, the DHT node count beside them, muted and giving way to the rates below
 * 768 px, and the actions at the end. The Add torrent button is the violet fill the plan names for
 * the primary action, and it opens the Add dialog the screen mounts. Sign out appears only when there
 * is a session to end, because on a server with logins off there is nobody signed in.
 *
 * The visible version is this bundle's own build constant. The remote text here is the tooltip's
 * engine version and the DHT count, both from this server's own `/session` route; the pill's words
 * are this file's, built around a number.
 *
 * Inside the desktop app the header draws no strip of its own: it puts the mark and the pill, then the
 * rates and the buttons, into the app's title bar through the slots in `titleBarSlots`, with the
 * buttons at the toolbar's 36px so they fit the bar.
 *
 * A refused click on `Use alternative limits` shows the server's own words beside the toggle until the
 * next click; the settings are read again either way, so the toggle shows what the server holds.
 *
 * While the settings the header already reads say the server knows a newer release, the Settings
 * button carries a 6 px dot in the error colour at the icon's top right and its accessible name says
 * `Settings, update available`. An answer without the `updates` section is an older server's: no dot.
 *
 * @module components/Header
 */
import { useCallback, useEffect, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { LogOut, Plus, Settings } from 'lucide-react'
import { errorMessage } from '../api/client'
import type { Api, AltSpeedSettings } from '../api/client'
import { formatRate } from '../format'
import type { LinkState } from '../live'
import Button from './Button'
import { useTitleBarSlots } from './titleBarSlots'

export interface HeaderProps {
  /** The engine library's version from `GET /api/v1/session`, or null until that answer has come. It is tooltip decoration only: the version the header displays is `__APP_VERSION__`, featherbittorrent's own, injected at build time. */
  engineVersion: string | null
  /** How the link to the server stands, as the refresh loop last reported it. */
  link: LinkState
  /** Bytes per second summed over every row, whatever the filters show. */
  totalDown: number
  totalUp: number
  /** Nodes in the server's DHT routing tables. The count shows whatever the server says: null, like zero, reads as `DHT 0`. */
  dhtNodes: number | null
  /** Whether there is a session to end. */
  signedIn: boolean
  onSignOut(): void
  /** Opens the Settings screen. */
  onSettings(): void
  /** Opens the Add torrent dialog. */
  onAdd(): void
  /** Whether a modal view covers the page: the header is then out of reach. */
  inert?: boolean
  /** The proxy warning, when the screen has one to show: it sits beside the connection pill, in the desktop app's title bar too. */
  proxyBanner?: ReactNode
  /** The client the header reads the alternative limits through. No client, no toggle. */
  client?: Api
}

/** The pill's words while a retry pause is running: it counts down once per second and, when the pause is spent, says the retry is happening rather than showing a frozen number. The header keys it on the loop's failure count rather than on the pause, because the top of the ladder repeats: two 30-second pauses in a row are two failures, and the second one starts its count over instead of inheriting the first one's spent zero. */
function PauseCountdown({ retryIn }: { retryIn: number }) {
  const [secondsLeft, setSecondsLeft] = useState(retryIn)
  useEffect(() => {
    const timer = setInterval(() => {
      setSecondsLeft((left) => (left > 0 ? left - 1 : 0))
    }, 1_000)
    return () => {
      clearInterval(timer)
    }
  }, [])
  if (secondsLeft <= 0) return <>Reconnecting...</>
  return <>Reconnecting in {secondsLeft} s</>
}

export default function Header({
  engineVersion,
  link,
  totalDown,
  totalUp,
  dhtNodes,
  signedIn,
  onSignOut,
  onSettings,
  onAdd,
  inert = false,
  proxyBanner = null,
  client,
}: HeaderProps) {
  const lost = link.phase === 'lost'
  const slots = useTitleBarSlots()
  const desktop = slots !== null
  // The alternative limits, as the settings last said them: null until the answer lands, or on a
  // server that has no `alt_speed` at all (which is then not shown).
  const [alt, setAlt] = useState<AltSpeedSettings | null>(null)
  const [altBusy, setAltBusy] = useState(false)
  // The server's words for the last click it refused, until the next click.
  const [altProblem, setAltProblem] = useState<string | null>(null)
  // Whether the server knows a newer release: the Settings button's dot. Only an answer that names
  // one lights it; an older server's answer has no `updates` at all, and a failed read keeps
  // whatever was last shown, like the toggle.
  const [updateAvailable, setUpdateAvailable] = useState(false)
  // The mounted flag: a read that lands after the header left the screen does nothing. The id:
  // only the answer to the latest read is applied, so a slow read never overwrites a newer one.
  const mounted = useRef(false)
  const requestId = useRef(0)
  const busy = useRef(false)

  const refresh = useCallback(async () => {
    if (client === undefined) return
    const id = ++requestId.current
    try {
      const all = await client.settings()
      if (!mounted.current || id !== requestId.current) return
      // An answer without the alternative pair is not the pair: the toggle stays off.
      if (typeof all?.alt_speed === 'object' && all.alt_speed !== null) setAlt(all.alt_speed)
      // The dot: only an answer that names a newer release lights it.
      const available = all?.updates?.available
      setUpdateAvailable(available !== undefined && available !== null)
    } catch {
      // A read that failed keeps whatever was last shown.
    }
  }, [client])

  useEffect(() => {
    if (client === undefined) return
    mounted.current = true
    // refresh is async: the state it sets lands after the read, not in the effect body.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    void refresh()
    const timer = setInterval(() => {
      void refresh()
    }, 60_000)
    return () => {
      mounted.current = false
      clearInterval(timer)
    }
  }, [client, refresh])

  async function toggleAlt(): Promise<void> {
    if (client === undefined || alt === null || busy.current) return
    busy.current = true
    setAltBusy(true)
    setAltProblem(null)
    try {
      await client.setAltSpeedActive(!alt.active)
    } catch (cause) {
      // Said beside the toggle; the re-read below shows the truth, whatever the server did.
      if (mounted.current) setAltProblem(errorMessage(cause))
    } finally {
      busy.current = false
      if (mounted.current) setAltBusy(false)
    }
    if (!mounted.current) return
    // After a click the header re-reads the settings, the same way it reads them every 60 s.
    await refresh()
  }
  const brand = (
    <div className="flex items-center gap-2.5">
      <img className={`${desktop ? 'h-5' : 'h-6.5'} w-auto object-contain`} src="/favicon.png" alt="" />
      <span
        className={`text-[15px] font-semibold tracking-[-0.01em] text-strong ${desktop ? 'max-lg:hidden' : ''}`}
      >
        featherbittorrent
      </span>
      <span
        className="font-mono text-xs text-muted"
        title={engineVersion === null ? undefined : `engine ${engineVersion}`}
      >
        v{__APP_VERSION__}
      </span>
    </div>
  )
  const pill = (
    <div className="flex items-center gap-2 rounded-control border border-rule bg-surface px-2.5 py-1">
      <span aria-hidden="true" className={`h-2 w-2 rounded-full ${lost ? 'bg-error' : 'bg-connection'}`} />
      <span className={`text-[13px] font-medium ${lost ? 'text-error' : 'text-strong'}`}>
        {lost ? <PauseCountdown key={link.attempt} retryIn={link.retryIn} /> : 'Connected'}
      </span>
    </div>
  )
  const rates = (
    <div className={`flex items-center gap-4 font-mono text-[13px] ${desktop ? '' : 'ml-auto flex-wrap'}`}>
      <span className="text-muted">
        ↓ <span className="text-strong">{formatRate(totalDown)}</span>
      </span>
      <span className="text-muted">
        ↑ <span className="text-strong">{formatRate(totalUp)}</span>
      </span>
      <span className={`text-muted ${desktop ? 'max-xl:hidden' : 'max-md:hidden'}`}>DHT {dhtNodes ?? 0}</span>
    </div>
  )
  const size = desktop ? 'sm' : 'md'
  const toggle = alt !== null && (
    <div className="flex items-center gap-2">
      <Button
        size={size}
        variant="secondary"
        aria-pressed={alt.active}
        aria-busy={altBusy}
        className="aria-pressed:border-accent-light aria-pressed:text-strong"
        onClick={() => {
          void toggleAlt()
        }}
      >
        Use alternative limits
      </Button>
      {alt.active && <span className="text-[13px] text-muted">Alternative limits on</span>}
      {altProblem !== null && (
        <span role="alert" className="text-[13px] text-error">
          {altProblem}
        </span>
      )}
    </div>
  )
  const buttons = (
    <div className="flex items-center gap-2">
      {toggle}
      <Button size={size} onClick={onAdd}>
        <Plus className="h-4 w-4" aria-hidden="true" />
        Add torrent
      </Button>
      <Button
        size={size}
        variant="secondary"
        data-settings-opener
        aria-label={updateAvailable ? 'Settings, update available' : undefined}
        onClick={() => { onSettings() }}
      >
        <span className="relative inline-flex">
          <Settings className="h-4 w-4" aria-hidden="true" />
          {updateAvailable && (
            <span
              aria-hidden="true"
              data-update-dot
              className="absolute -top-1 -right-1 h-1.5 w-1.5 rounded-full bg-error"
            />
          )}
        </span>
        Settings
      </Button>
      {signedIn && (
        <Button size={size} variant="secondary" onClick={onSignOut}>
          <LogOut className="h-4 w-4" aria-hidden="true" />
          Sign out
        </Button>
      )}
    </div>
  )

  // Inside the desktop app the header has no strip of its own: its parts go into the app's title bar.
  if (desktop) {
    return (
      <>
        {slots.lead !== null &&
          createPortal(
            <div inert={inert} className="flex min-w-0 items-center gap-4">
              {brand}
              {pill}
              {proxyBanner}
            </div>,
            slots.lead,
          )}
        {slots.actions !== null &&
          createPortal(
            <div inert={inert} className="flex items-center gap-4">
              {rates}
              {buttons}
            </div>,
            slots.actions,
          )}
      </>
    )
  }

  return (
    <header inert={inert} className="flex flex-wrap items-center gap-4 border-b border-rule bg-sunken px-5 py-3">
      {brand}
      {pill}
      {proxyBanner}
      {rates}
      {buttons}
    </header>
  )
}
