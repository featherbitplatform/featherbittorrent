/**
 * The Connection section of Settings: the listening port and the random-port switch, the two port
 * forwarding switches, the two peer limits and the encryption policy.
 *
 * One Save sends the whole section, flat, to `PUT /api/v1/settings/connection`. The three numbers are
 * checked in the form first (`connection-fields.ts`, the server's own rules) and a refusal is shown with
 * nothing sent. A refusal the server gives (`Can't listen on port <N>: <reason>`, for one) is shown under
 * the form with the server's own words, and every field stays as typed.
 *
 * `500 interface_not_applied` is not a failure: the server saved the section and the engine sends nothing
 * until it can apply it. The same holds for `500 connection_not_applied` with a line that starts with
 * `Saved` (saved and bound, and the engine did not take all of it); any other `connection_not_applied` is
 * a failure. The section shows the server's line and reads the settings again, so the form holds what was
 * saved; a field edited, or another save started, before that read answers is not replaced.
 *
 * A save's answer replaces the form only when nothing was typed while it was out; otherwise it becomes
 * what "unsaved" is measured against and the typed values stay, still unsaved, with no `Saved.` over them.
 *
 * A server older than the connection setting answers `404`, or answers the settings without the
 * `connection` object: the section then says so and nothing else is shown, with nothing left unsaved.
 *
 * @module components/settings/ConnectionSection
 */
import { useEffect, useRef, useState } from 'react'
import { ApiError, errorMessage } from '../../api/client'
import type { Api, ConnectionSettings, Encryption } from '../../api/client'
import { useConnection } from '../../connection'
import { displaySafe } from '../../format'
import Banner from '../Banner'
import Button from '../Button'
import TextField from '../TextField'
import { TOO_OLD } from './SpeedSection'
import { checkConnection } from './connection-fields'
import { useSectionDirty } from './useSectionDirty'

const PROXY_NOTE = 'While a proxy is set, incoming connections and port forwarding are off.'

const ENCRYPTIONS: Array<{ value: Encryption; label: string }> = [
  { value: 'preferred', label: 'Preferred' },
  { value: 'forced', label: 'Forced' },
  { value: 'disabled', label: 'Disabled' },
]

const FIELD =
  'box-border min-h-10 rounded-control border border-rule bg-sunken px-3 text-strong outline-none focus-visible:border-accent-light focus-visible:ring-2 focus-visible:ring-accent-soft'
const CHECKBOX = 'h-4 w-4 accent-accent'
const ROW = 'flex items-center gap-2 text-[13px] text-body'

interface Values {
  port: string
  randomPort: boolean
  upnp: boolean
  natpmp: boolean
  max: string
  perTorrent: string
  encryption: Encryption
}

/** The policy as the form holds it: an unknown value reads as `preferred`, the engine's default. */
function encryptionOf(value: string): Encryption {
  return value === 'forced' || value === 'disabled' ? value : 'preferred'
}

function fromSettings(connection: ConnectionSettings): Values {
  return {
    port: String(connection.listen_port),
    randomPort: connection.random_port,
    upnp: connection.upnp,
    natpmp: connection.natpmp,
    max: String(connection.max_connections),
    perTorrent: String(connection.max_connections_per_torrent),
    encryption: encryptionOf(connection.encryption),
  }
}

function same(a: Values, b: Values): boolean {
  return (
    a.port === b.port &&
    a.randomPort === b.randomPort &&
    a.upnp === b.upnp &&
    a.natpmp === b.natpmp &&
    a.max === b.max &&
    a.perTorrent === b.perTorrent &&
    a.encryption === b.encryption
  )
}

/**
 * Whether a refused save stood all the same: `interface_not_applied` (saved, nothing sent until the engine
 * can apply it), or `connection_not_applied` with the server's `Saved and bound...` line.
 */
function savedAnyway(cause: unknown): cause is ApiError {
  if (!(cause instanceof ApiError)) return false
  if (cause.code === 'interface_not_applied') return true
  return cause.code === 'connection_not_applied' && errorMessage(cause).startsWith('Saved')
}

/** The connection object of a settings answer, or null when the server has none. */
function connectionOf(all: unknown): ConnectionSettings | null {
  const section = (all as { connection?: unknown } | null)?.connection
  return typeof section === 'object' && section !== null ? (section as ConnectionSettings) : null
}

export default function ConnectionSection({ client: given }: { client?: Api }) {
  const connection = useConnection()
  const client = given ?? connection.api
  // What the server last said: the port in use and the proxy note come from here.
  const [server, setServer] = useState<ConnectionSettings | null>(null)
  const [values, setValues] = useState<Values | null>(null)
  // The values as the server last held them: what "unsaved" is measured against.
  const [base, setBase] = useState<Values | null>(null)
  const [tooOld, setTooOld] = useState(false)
  const [loadFailed, setLoadFailed] = useState<string | null>(null)
  const [problem, setProblem] = useState<string | null>(null)
  // The server's line after a save it kept but the engine could not apply yet.
  const [notice, setNotice] = useState<string | null>(null)
  const [saved, setSaved] = useState(false)
  const [busy, setBusy] = useState(false)
  // Set synchronously: a second Enter or click in the same tick must not send a second save.
  const savingRef = useRef(false)
  const live = useRef(true)
  // Bumped by every edit and every save: a read that started before one does not replace the form.
  const generation = useRef(0)

  function show(next: ConnectionSettings): void {
    setServer(next)
    setValues(fromSettings(next))
    setBase(fromSettings(next))
  }

  useEffect(() => {
    live.current = true
    client.settings().then(
      (all) => {
        if (!live.current) return
        const section = connectionOf(all)
        if (section === null) setTooOld(true)
        else show(section)
      },
      (cause: unknown) => {
        if (!live.current) return
        if (cause instanceof ApiError && cause.status === 404) setTooOld(true)
        else setLoadFailed(errorMessage(cause))
      },
    )
    return () => {
      live.current = false
    }
  }, [client])

  const dirty = !tooOld && values !== null && base !== null && !same(values, base)

  async function save(): Promise<boolean> {
    if (values === null || savingRef.current) return false
    setSaved(false)
    setNotice(null)
    const checked = checkConnection({ port: values.port, max: values.max, perTorrent: values.perTorrent })
    if (!checked.ok) {
      setProblem(checked.problem)
      return false
    }
    setProblem(null)
    savingRef.current = true
    setBusy(true)
    generation.current += 1
    const mine = generation.current
    const sent = values
    try {
      const answer = await client.saveConnection({
        ...checked.value,
        random_port: values.randomPort,
        upnp: values.upnp,
        natpmp: values.natpmp,
        encryption: values.encryption,
      })
      const section = connectionOf(answer)
      // Edited since the save went out: the answer is what is saved now, and the form keeps what was typed.
      const untouched = generation.current === mine
      if (section !== null) {
        if (untouched) show(section)
        else {
          setServer(section)
          setBase(fromSettings(section))
        }
      }
      if (untouched) setSaved(true)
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
        reload(mine)
        return true
      }
      // The server's own words; every field stays as typed.
      setProblem(errorMessage(cause))
      return false
    } finally {
      savingRef.current = false
      setBusy(false)
    }
  }

  /** Reads the settings again after a kept save; `mine` is that save's generation. */
  function reload(mine: number): void {
    client.settings().then(
      (all) => {
        const section = connectionOf(all)
        if (!live.current || section === null) return
        // Edited or saved again since: only the engine facts (the port in use, the proxy note) are taken in.
        if (generation.current === mine) show(section)
        else setServer(section)
      },
      () => {
        // The save stands; the form keeps what was sent.
      },
    )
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
    generation.current += 1
    setValues({ ...values!, ...next })
    setSaved(false)
  }

  const inUse = server.port_in_use !== null && server.port_in_use !== server.listen_port ? server.port_in_use : null

  return (
    <form
      className="flex max-w-md flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        void save()
      }}
    >
      {notice !== null && <Banner>{displaySafe(notice)}</Banner>}
      <TextField
        label="Listening port"
        inputMode="numeric"
        className="font-mono"
        value={values.port}
        onChange={(event) => change({ port: event.target.value })}
      />
      {inUse !== null && <p className="text-[12px] text-muted">{`Port in use now: ${inUse}`}</p>}
      <label className={ROW}>
        <input
          type="checkbox"
          className={CHECKBOX}
          checked={values.randomPort}
          onChange={(event) => change({ randomPort: event.target.checked })}
        />
        Use a random port on each start
      </label>
      <label className={ROW}>
        <input
          type="checkbox"
          className={CHECKBOX}
          checked={values.upnp}
          onChange={(event) => change({ upnp: event.target.checked })}
        />
        Forward the port with UPnP
      </label>
      <label className={ROW}>
        <input
          type="checkbox"
          className={CHECKBOX}
          checked={values.natpmp}
          onChange={(event) => change({ natpmp: event.target.checked })}
        />
        Forward the port with NAT-PMP
      </label>
      {server.incoming_off_for_proxy && <p className="text-[12px] text-muted">{PROXY_NOTE}</p>}
      <TextField
        label="Maximum connections"
        inputMode="numeric"
        className="font-mono"
        value={values.max}
        onChange={(event) => change({ max: event.target.value })}
      />
      <TextField
        label="Maximum connections per torrent"
        inputMode="numeric"
        className="font-mono"
        value={values.perTorrent}
        onChange={(event) => change({ perTorrent: event.target.value })}
      />
      <div className="flex flex-col gap-1.5">
        <label htmlFor="connection-encryption" className="text-[13px] text-body">
          Encryption
        </label>
        <select
          id="connection-encryption"
          value={values.encryption}
          onChange={(event) => change({ encryption: encryptionOf(event.target.value) })}
          className={`${FIELD} cursor-pointer`}
        >
          {ENCRYPTIONS.map((e) => (
            <option key={e.value} value={e.value}>
              {e.label}
            </option>
          ))}
        </select>
      </div>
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
