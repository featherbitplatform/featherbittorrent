/**
 * The Privacy section of Settings: the DHT, peer exchange and local peer discovery switches, the network
 * interface traffic is bound to, and the IP blocklist.
 *
 * One Save sends the whole section to `PUT /api/v1/settings/privacy`, every key every time (`interface`
 * and `blocklist` as `null` for none): the route refuses a partial body. A switch an override keeps off
 * (`forced_off`) is shown off and cannot be changed, with the reason beside it; its stored value is what
 * a save sends back, so it returns when the override goes. `Off while a proxy is set` is said only for a
 * switch a proxy turns off: local peer discovery and the DHT, never peer exchange. Local peer discovery
 * under an interface binding has its own words, and any other reason (an offline run, or an engine state
 * that lasts until the next save) is `Off for this run`.
 *
 * `Network interface` offers `Any` and the names the engine's machine has. A saved name that is not in
 * that list (the interface is away) is still offered and stays selected, so a save never unbinds by
 * accident; while it is away the section says `Waiting for <interface>: no traffic until it is back`.
 *
 * A save answers before the blocklist load it starts, so after a save that changed the source the section
 * reads the settings again every `poll.every` milliseconds until the blocklist state differs from the one
 * before the save, at most `poll.tries` times (by default 32 reads 2 seconds apart, past the server's
 * 60-second bound on a load), and never after the section closes. Another save or update stops that loop;
 * when the blocklist state has not settled yet, the newer save starts it again, whatever it changed.
 * `Update now` waits for its own answer, but the server waits at most 10 seconds for the load: when the
 * answer still has the state from before the click, the section reads again the same way. A read again
 * only updates what the server says about the engine, never what is being typed.
 *
 * `500 interface_not_applied` is not a failure: the server saved the section and sends nothing until the
 * engine can apply it, so the section shows the server's line and reads the settings again. The same holds
 * for `500 privacy_not_applied` with a line that starts with `Saved` (the interface was bound and saved,
 * another part was not taken); any other `privacy_not_applied` is a failure. A server
 * older than the privacy setting answers `404` or has no `privacy` object: the section says so, with
 * nothing left unsaved. A server older than `Update now` (a `404` on it) affects only that control.
 *
 * A save's answer replaces the form only when nothing was typed while it was out; otherwise it becomes what
 * "unsaved" is measured against and the typed values stay, still unsaved, with no `Saved.` over them.
 *
 * Every text from the server (interface names, the blocklist problem, error lines) is drawn as text.
 *
 * @module components/settings/PrivacySection
 */
import { useEffect, useRef, useState } from 'react'
import { ApiError, errorMessage } from '../../api/client'
import type { Api, BlocklistState, ForcedOff, PrivacySettings } from '../../api/client'
import { useConnection } from '../../connection'
import { displaySafe } from '../../format'
import Banner from '../Banner'
import Button from '../Button'
import TextField from '../TextField'
import { TOO_OLD } from './SpeedSection'
import { BAD_SOURCE, parseBlocklistSource } from './connection-fields'
import { useSectionDirty } from './useSectionDirty'

const INTERFACE_HELP = 'Traffic leaves only through this interface. Names are still looked up by the system.'
const OFF_FOR_PROXY = 'Off while a proxy is set'
const OFF_FOR_INTERFACE = 'Off while a network interface is set'
const OFF_FOR_RUN = 'Off for this run'

const FIELD =
  'box-border min-h-10 rounded-control border border-rule bg-sunken px-3 text-strong outline-none focus-visible:border-accent-light focus-visible:ring-2 focus-visible:ring-accent-soft'
const CHECKBOX = 'h-4 w-4 accent-accent'
const ROW = 'flex items-center gap-2 text-[13px] text-body'

/** How often, and how many times, the settings are read again after a save that changed the source. */
export interface Poll {
  every: number
  tries: number
}

const DEFAULT_POLL: Poll = { every: 2000, tries: 32 }

type Switch = 'dht' | 'pex' | 'lsd'

const SWITCHES: Array<{ key: Switch; label: string }> = [
  { key: 'dht', label: 'DHT' },
  { key: 'pex', label: 'Peer exchange' },
  { key: 'lsd', label: 'Local peer discovery' },
]

interface Values {
  dht: boolean
  pex: boolean
  lsd: boolean
  /** The chosen name, `''` for Any. */
  iface: string
  source: string
}

function fromSettings(privacy: PrivacySettings): Values {
  return {
    dht: privacy.dht,
    pex: privacy.pex,
    lsd: privacy.lsd,
    iface: privacy.interface ?? '',
    source: privacy.blocklist ?? '',
  }
}

function same(a: Values, b: Values): boolean {
  return a.dht === b.dht && a.pex === b.pex && a.lsd === b.lsd && a.iface === b.iface && a.source === b.source
}

function sameState(a: BlocklistState, b: BlocklistState): boolean {
  return a.ranges === b.ranges && a.skipped === b.skipped && a.updated_unix === b.updated_unix && a.problem === b.problem
}

const NO_STATE: BlocklistState = { ranges: 0, skipped: 0, updated_unix: null, problem: null }
const NOTHING_FORCED: ForcedOff = { dht: false, pex: false, lsd: false }

/** The privacy object of a settings answer with its engine facts defaulted, or null when the server has none. */
function privacyOf(all: unknown): PrivacySettings | null {
  const section = (all as { privacy?: unknown } | null)?.privacy
  if (typeof section !== 'object' || section === null) return null
  const privacy = section as PrivacySettings
  return {
    ...privacy,
    interface: privacy.interface ?? null,
    blocklist: privacy.blocklist ?? null,
    forced_off: { ...NOTHING_FORCED, ...privacy.forced_off },
    interfaces: Array.isArray(privacy.interfaces) ? privacy.interfaces : [],
    blocklist_state: { ...NO_STATE, ...privacy.blocklist_state },
  }
}

/**
 * Whether a refused save stood all the same: `interface_not_applied` (saved, nothing sent until the engine
 * can apply it), or `privacy_not_applied` with the server's `Saved and bound...` line.
 */
function savedAnyway(cause: unknown): cause is ApiError {
  if (!(cause instanceof ApiError)) return false
  if (cause.code === 'interface_not_applied') return true
  return cause.code === 'privacy_not_applied' && errorMessage(cause).startsWith('Saved')
}

/** Whether the settings answer names a proxy. */
function proxySetIn(all: unknown): boolean {
  const type = (all as { proxy?: { type?: unknown } } | null)?.proxy?.type
  return type === 'http' || type === 'socks5'
}

export default function PrivacySection({ client: given, poll = DEFAULT_POLL }: { client?: Api; poll?: Poll }) {
  const connection = useConnection()
  const client = given ?? connection.api
  // What the server last said: the switches it keeps off, the interfaces, the blocklist state.
  const [server, setServer] = useState<PrivacySettings | null>(null)
  const [proxySet, setProxySet] = useState(false)
  const [values, setValues] = useState<Values | null>(null)
  // The values as the server last held them: what "unsaved" is measured against.
  const [base, setBase] = useState<Values | null>(null)
  const [tooOld, setTooOld] = useState(false)
  const [loadFailed, setLoadFailed] = useState<string | null>(null)
  const [problem, setProblem] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [saved, setSaved] = useState(false)
  const [busy, setBusy] = useState(false)
  const [updating, setUpdating] = useState(false)
  const [updateTooOld, setUpdateTooOld] = useState(false)
  const [updateProblem, setUpdateProblem] = useState<string | null>(null)
  // Set synchronously: a second Enter or click in the same tick must not send a second save.
  const savingRef = useRef(false)
  const live = useRef(true)
  const updatingRef = useRef(false)
  // Bumped by every save and update: a read-again loop of an older one stops.
  const generation = useRef(0)
  // Bumped by every edit: a read that started before it does not replace the form.
  const edits = useRef(0)
  // The blocklist state a read-again loop waits to see change, until it settles or gives up: a newer save
  // stops that loop and starts it again from here.
  const awaited = useRef<BlocklistState | null>(null)
  // The pending read-again timer, cleared when the section closes.
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)

  /** Takes in what the server said about the engine, leaving the form as it is. */
  function absorb(all: unknown): PrivacySettings | null {
    const section = privacyOf(all)
    if (section !== null) {
      setServer(section)
      setProxySet(proxySetIn(all))
    }
    return section
  }

  /** Takes in a whole answer: the form and what it is measured against become what the server holds. */
  function show(all: unknown): void {
    const section = absorb(all)
    if (section === null) return
    setValues(fromSettings(section))
    setBase(fromSettings(section))
  }

  useEffect(() => {
    live.current = true
    client.settings().then(
      (all) => {
        if (!live.current) return
        if (privacyOf(all) === null) setTooOld(true)
        else show(all)
      },
      (cause: unknown) => {
        if (!live.current) return
        if (cause instanceof ApiError && cause.status === 404) setTooOld(true)
        else setLoadFailed(errorMessage(cause))
      },
    )
    return () => {
      live.current = false
      generation.current += 1
      if (timer.current !== null) clearTimeout(timer.current)
      timer.current = null
    }
    // `show` only sets state, but it calls `absorb`, a function of this render, so the rule would ask for it
    // and rerun the load on every render; the load runs once per client.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client])

  /** Reads the settings again until the blocklist state is not `before` any more, a bounded number of times. */
  function readUntilSettled(before: BlocklistState, mine: number, left: number): void {
    awaited.current = left > 0 ? before : null
    if (left <= 0) return
    timer.current = setTimeout(() => {
      timer.current = null
      if (!live.current || generation.current !== mine) return
      client.settings().then(
        (all) => {
          if (!live.current || generation.current !== mine) return
          const section = absorb(all)
          if (section !== null && !sameState(section.blocklist_state, before)) {
            awaited.current = null
            return
          }
          readUntilSettled(before, mine, left - 1)
        },
        () => {
          if (live.current && generation.current === mine) readUntilSettled(before, mine, left - 1)
        },
      )
    }, poll.every)
  }

  const dirty = !tooOld && values !== null && base !== null && !same(values, base)

  async function save(): Promise<boolean> {
    if (values === null || base === null || server === null || savingRef.current) return false
    setSaved(false)
    setNotice(null)
    const source = parseBlocklistSource(values.source)
    if (!source.ok) {
      setProblem(BAD_SOURCE)
      return false
    }
    setProblem(null)
    savingRef.current = true
    setBusy(true)
    generation.current += 1
    const mine = generation.current
    const sent = values
    const sourceChanged = source.value !== (base.source.trim() === '' ? null : base.source)
    // A load an earlier save started and nobody has seen finish is still waited for.
    const pending = awaited.current
    const before = sourceChanged || pending === null ? server.blocklist_state : pending
    const settle = (): void => {
      if (sourceChanged || pending !== null) readUntilSettled(before, mine, poll.tries)
    }
    const typed = edits.current
    try {
      const answer = await client.savePrivacy({
        dht: values.dht,
        pex: values.pex,
        lsd: values.lsd,
        interface: values.iface === '' ? null : values.iface,
        blocklist: source.value,
      })
      // Edited since the save went out: the answer is what is saved now, and the form keeps what was typed.
      if (edits.current === typed) {
        show(answer)
        setSaved(true)
      } else {
        const section = absorb(answer)
        if (section !== null) setBase(fromSettings(section))
      }
      settle()
      return true
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 404) {
        setTooOld(true)
        return false
      }
      if (savedAnyway(cause)) {
        // Saved: the form holds what was sent until the settings read again say what the server has.
        setBase(sent)
        setNotice(errorMessage(cause))
        client.settings().then(
          (all) => {
            if (!live.current || generation.current !== mine) return
            // Something typed since the save stays: only the engine facts are taken in.
            if (edits.current === typed) show(all)
            else absorb(all)
          },
          () => {
            // The save stands; the form keeps what was sent.
          },
        )
        settle()
        return true
      }
      // The server's own words; every field stays as typed. A load an earlier save started is still waited for.
      setProblem(errorMessage(cause))
      if (pending !== null) readUntilSettled(pending, mine, poll.tries)
      return false
    } finally {
      savingRef.current = false
      setBusy(false)
    }
  }

  async function updateNow(): Promise<void> {
    if (updatingRef.current || server === null) return
    updatingRef.current = true
    generation.current += 1
    const mine = generation.current
    const before = server.blocklist_state
    setUpdating(true)
    setUpdateProblem(null)
    try {
      const answer = await client.updateBlocklist()
      if (!live.current) return
      const section = absorb(answer)
      // The server stopped waiting before the load was done: read again until it is.
      if (section !== null && sameState(section.blocklist_state, before) && generation.current === mine) {
        readUntilSettled(before, mine, poll.tries)
      } else if (section !== null && !sameState(section.blocklist_state, before)) {
        awaited.current = null
      }
    } catch (cause) {
      if (!live.current) return
      if (cause instanceof ApiError && cause.status === 404) setUpdateTooOld(true)
      else setUpdateProblem(errorMessage(cause))
    } finally {
      updatingRef.current = false
      if (live.current) setUpdating(false)
    }
  }

  useSectionDirty(dirty, save)

  if (tooOld) return <Banner>{TOO_OLD}</Banner>
  if (values === null || server === null) {
    return loadFailed === null ? (
      <p className="text-[13px] text-muted">Loading...</p>
    ) : (
      <Banner tone="danger">{loadFailed}</Banner>
    )
  }

  function change(next: Partial<Values>): void {
    edits.current += 1
    setValues({ ...values!, ...next })
    setSaved(false)
  }

  // The core's proxy rule: any proxy keeps local peer discovery off, an HTTP proxy (or a SOCKS5 one that
  // does not relay UDP) the DHT, and no proxy ever peer exchange. The settings answer does not say whether
  // a SOCKS5 proxy relays UDP, so a DHT forced off under any proxy names the proxy.
  function reason(key: Switch): string {
    if (key === 'pex') return OFF_FOR_RUN
    if (proxySet) return OFF_FOR_PROXY
    if (key === 'lsd' && server!.interface !== null) return OFF_FOR_INTERFACE
    return OFF_FOR_RUN
  }

  // Any, the machine's names, then a saved or chosen name the machine does not list now.
  const names = [...server.interfaces]
  for (const name of [base?.iface ?? '', values.iface]) {
    if (name !== '' && !names.includes(name)) names.push(name)
  }
  const waiting = server.interface !== null && server.interface_up === false
  const state = server.blocklist_state
  const counted = state.updated_unix !== null || state.ranges > 0 || state.skipped > 0

  return (
    <form
      className="flex max-w-md flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        void save()
      }}
    >
      {notice !== null && <Banner>{displaySafe(notice)}</Banner>}
      {SWITCHES.map(({ key, label }) => {
        const forced = server.forced_off[key]
        const why = `privacy-${key}-forced`
        return (
          <div key={key} className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <label className={ROW}>
              <input
                type="checkbox"
                className={CHECKBOX}
                checked={forced ? false : values[key]}
                disabled={forced}
                aria-describedby={forced ? why : undefined}
                onChange={(event) => change({ [key]: event.target.checked })}
              />
              {label}
            </label>
            {forced && (
              <span id={why} className="text-[12px] text-muted">
                {reason(key)}
              </span>
            )}
          </div>
        )
      })}
      {waiting && <Banner>{`Waiting for ${displaySafe(server.interface!)}: no traffic until it is back`}</Banner>}
      <div className="flex flex-col gap-1.5">
        <label htmlFor="privacy-interface" className="text-[13px] text-body">
          Network interface
        </label>
        <select
          id="privacy-interface"
          value={values.iface}
          onChange={(event) => change({ iface: event.target.value })}
          className={`${FIELD} cursor-pointer font-mono`}
        >
          <option value="">Any</option>
          {names.map((name, index) => (
            <option key={`${index}-${name}`} value={name}>
              {displaySafe(name)}
            </option>
          ))}
        </select>
        <p className="text-[12px] text-muted">{INTERFACE_HELP}</p>
      </div>
      <fieldset className="flex flex-col gap-2 border-0 p-0">
        <legend className="mb-2 text-[13px] text-body">Blocklist</legend>
        <TextField
          label="File or web address"
          className="font-mono"
          autoComplete="off"
          spellCheck={false}
          value={values.source}
          onChange={(event) => change({ source: event.target.value })}
        />
        {state.problem !== null && <Banner tone="danger">{displaySafe(state.problem)}</Banner>}
        {counted && (
          <p className="font-mono text-[12px] text-muted">
            <span>{`${state.ranges} ranges blocked`}</span>
            {', '}
            <span>{`${state.skipped} lines skipped`}</span>
          </p>
        )}
        {server.blocklist !== null &&
          (updateTooOld ? (
            <p className="text-[12px] text-muted">{TOO_OLD}</p>
          ) : (
            <div>
              <Button type="button" variant="secondary" disabled={updating} onClick={() => void updateNow()}>
                Update now
              </Button>
            </div>
          ))}
        {updateProblem !== null && (
          <p role="alert" className="text-[13px] text-error">
            {displaySafe(updateProblem)}
          </p>
        )}
      </fieldset>
      {problem !== null && (
        <p role="alert" className="text-[13px] text-error">
          {displaySafe(problem)}
        </p>
      )}
      {saved && <p className="text-[13px] text-muted">Saved.</p>}
      <div>
        <Button type="submit" disabled={busy}>
          Save
        </Button>
      </div>
    </form>
  )
}
