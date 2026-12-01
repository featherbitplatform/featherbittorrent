// @vitest-environment jsdom
/**
 * The Privacy section of Settings: the three discovery switches, the network interface and the
 * blocklist.
 *
 * @module components/settings/PrivacySection.test
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ReactNode } from 'react'
import PrivacySection from './PrivacySection'
import { SectionDirtyContext } from './useSectionDirty'
import type { DirtyEntry } from './useSectionDirty'
import { TOO_OLD } from './SpeedSection'
import { ApiError } from '../../api/client'
import type { Api, BlocklistState, PrivacyChange, PrivacySettings, ProductSettings, ProxySettings } from '../../api/client'

afterEach(cleanup)

const SPEED = { download_kib: null, upload_kib: null, active_downloads: null, active_seeds: null, active_total: null }
const DOWNLOADS = {
  default_dir: '/data',
  unfinished_dir: null,
  start_paused: false,
  watch_dir: null,
  on_complete: { program: null, editable: false },
  watch_problem: null,
  on_complete_problem: null,
}
const NO_PROXY: ProxySettings = { type: 'none', password_saved: false, password_storage: 'config_file' }
const SOCKS: ProxySettings = { type: 'socks5', host: 'proxy.example', port: 1080, username: null, password_saved: false, password_storage: 'config_file' }

const EMPTY_STATE: BlocklistState = { ranges: 0, skipped: 0, updated_unix: null, problem: null }

const PRIVACY: PrivacySettings = {
  dht: true,
  pex: true,
  lsd: false,
  interface: null,
  blocklist: null,
  forced_off: { dht: false, pex: false, lsd: false },
  interface_up: null,
  interfaces: ['en0', 'wg0'],
  blocklist_state: EMPTY_STATE,
}

function all(privacy: PrivacySettings, proxy: ProxySettings = NO_PROXY): ProductSettings {
  return { speed: SPEED, downloads: DOWNLOADS, proxy, privacy }
}

function make(privacy: PrivacySettings, proxy: ProxySettings = NO_PROXY) {
  const settings = vi.fn((): Promise<ProductSettings> => Promise.resolve(all(privacy, proxy)))
  const savePrivacy = vi.fn(
    (change: PrivacyChange): Promise<ProductSettings> => Promise.resolve(all({ ...privacy, ...change }, proxy)),
  )
  const updateBlocklist = vi.fn((): Promise<ProductSettings> => Promise.resolve(all(privacy, proxy)))
  const client = { settings, savePrivacy, updateBlocklist } as unknown as Api
  return { client, settings, savePrivacy, updateBlocklist }
}

async function open(
  privacy: PrivacySettings = PRIVACY,
  proxy: ProxySettings = NO_PROXY,
  poll = { every: 5, tries: 3 },
) {
  const made = make(privacy, proxy)
  let entry: (() => DirtyEntry) | null = null
  const registry = { register: (next: (() => DirtyEntry) | null) => void (entry = next) }
  const Wrap = ({ children }: { children: ReactNode }) => (
    <SectionDirtyContext.Provider value={registry}>{children}</SectionDirtyContext.Provider>
  )
  render(<PrivacySection client={made.client} poll={poll} />, { wrapper: Wrap })
  await screen.findByLabelText('Network interface')
  return { ...made, dirty: () => entry!().dirty }
}

const box = (name: string) => screen.getByRole('checkbox', { name }) as HTMLInputElement
const iface = () => screen.getByLabelText('Network interface') as HTMLSelectElement
const source = () => screen.getByLabelText('File or web address') as HTMLInputElement
const save = () => fireEvent.click(screen.getByRole('button', { name: 'Save' }))
// The read-again tests run on fake timers with a long interval, so only an explicit advance reads again.
const SLOW = { every: 10_000, tries: 3 }
const tick = (times = 1) => act(() => vi.advanceTimersByTimeAsync(SLOW.every * times))
const LOADED: BlocklistState = { ranges: 42, skipped: 1, updated_unix: 2, problem: null }

const WHOLE: PrivacyChange = { dht: true, pex: true, lsd: false, interface: null, blocklist: null }

describe('the form', () => {
  it('privacy_section_loads_and_saves', async () => {
    const { savePrivacy } = await open()
    expect(box('DHT').checked).toBe(true)
    expect(box('Peer exchange').checked).toBe(true)
    expect(box('Local peer discovery').checked).toBe(false)
    expect(iface().value).toBe('')
    expect(source().value).toBe('')
    expect(screen.getByText('Traffic leaves only through this interface. Names are still looked up by the system.')).toBeTruthy()
    fireEvent.click(box('Peer exchange'))
    fireEvent.change(iface(), { target: { value: 'wg0' } })
    fireEvent.change(source(), { target: { value: '/srv/lists/level1.p2p' } })
    save()
    await waitFor(() => expect(savePrivacy).toHaveBeenCalledTimes(1))
    expect(savePrivacy).toHaveBeenCalledWith({
      dht: true,
      pex: false,
      lsd: false,
      interface: 'wg0',
      blocklist: '/srv/lists/level1.p2p',
    })
    expect(await screen.findByText('Saved.')).toBeTruthy()
  })

  it('an_untouched_form_saves_the_whole_section', async () => {
    const { savePrivacy } = await open()
    save()
    await waitFor(() => expect(savePrivacy).toHaveBeenCalledTimes(1))
    // Every key, the two nulls included: the server refuses a partial body.
    expect(savePrivacy.mock.calls[0][0]).toStrictEqual(WHOLE)
  })

  it('privacy_switches_forced_off_are_disabled_and_say_why', async () => {
    const forced = { ...PRIVACY, lsd: true, forced_off: { dht: true, pex: false, lsd: true } }
    const { savePrivacy } = await open(forced, SOCKS)
    expect(box('DHT').disabled).toBe(true)
    expect(box('DHT').checked).toBe(false)
    expect(box('Local peer discovery').disabled).toBe(true)
    expect(box('Local peer discovery').checked).toBe(false)
    expect(box('Peer exchange').disabled).toBe(false)
    expect(screen.getAllByText('Off while a proxy is set')).toHaveLength(2)
    expect(box('DHT').getAttribute('aria-describedby')).toBeTruthy()
    // The stored values go back as they were: the switch is shown off, not saved off.
    save()
    await waitFor(() => expect(savePrivacy).toHaveBeenCalledTimes(1))
    expect(savePrivacy).toHaveBeenCalledWith({ ...WHOLE, lsd: true })
  })

  it('a_switch_forced_off_without_a_proxy_does_not_claim_one', async () => {
    await open({ ...PRIVACY, forced_off: { dht: true, pex: false, lsd: false } })
    expect(box('DHT').disabled).toBe(true)
    expect(screen.getByText('Off for this run')).toBeTruthy()
    expect(screen.queryByText(/proxy/)).toBeNull()
  })

  it('the_forced_off_reason_names_what_forced_it', async () => {
    const HTTP: ProxySettings = { ...SOCKS, type: 'http', port: 8080 }
    const rows: Array<{ privacy: Partial<PrivacySettings>; proxy: ProxySettings; key: string; reason: string }> = [
      // Peer exchange: no proxy turns it off, whatever is set.
      { privacy: { forced_off: { dht: false, pex: true, lsd: false } }, proxy: SOCKS, key: 'Peer exchange', reason: 'Off for this run' },
      { privacy: { forced_off: { dht: false, pex: true, lsd: false } }, proxy: HTTP, key: 'Peer exchange', reason: 'Off for this run' },
      { privacy: { forced_off: { dht: false, pex: true, lsd: false } }, proxy: NO_PROXY, key: 'Peer exchange', reason: 'Off for this run' },
      // The DHT: an HTTP proxy, or a SOCKS5 one (the answer does not say whether it relays UDP).
      { privacy: { forced_off: { dht: true, pex: false, lsd: false } }, proxy: HTTP, key: 'DHT', reason: 'Off while a proxy is set' },
      { privacy: { forced_off: { dht: true, pex: false, lsd: false } }, proxy: SOCKS, key: 'DHT', reason: 'Off while a proxy is set' },
      { privacy: { forced_off: { dht: true, pex: false, lsd: false } }, proxy: NO_PROXY, key: 'DHT', reason: 'Off for this run' },
      // Local peer discovery: a proxy first, then a saved interface, else the run.
      { privacy: { lsd: true, interface: 'wg0', interface_up: true, forced_off: { dht: false, pex: false, lsd: true } }, proxy: SOCKS, key: 'Local peer discovery', reason: 'Off while a proxy is set' },
      { privacy: { lsd: true, interface: 'wg0', interface_up: true, forced_off: { dht: false, pex: false, lsd: true } }, proxy: NO_PROXY, key: 'Local peer discovery', reason: 'Off while a network interface is set' },
      { privacy: { lsd: true, forced_off: { dht: false, pex: false, lsd: true } }, proxy: NO_PROXY, key: 'Local peer discovery', reason: 'Off for this run' },
    ]
    for (const row of rows) {
      await open({ ...PRIVACY, ...row.privacy }, row.proxy)
      const described = box(row.key).getAttribute('aria-describedby')
      expect(box(row.key).disabled).toBe(true)
      expect([row.key, document.getElementById(described ?? '')?.textContent]).toEqual([row.key, row.reason])
      cleanup()
    }
  })

  it('local_discovery_off_for_an_interface_says_so', async () => {
    await open({ ...PRIVACY, lsd: true, interface: 'wg0', interface_up: true, forced_off: { dht: false, pex: false, lsd: true } })
    expect(screen.getByText('Off while a network interface is set')).toBeTruthy()
  })

  it('the_interface_list_offers_any_and_the_names', async () => {
    await open()
    expect([...iface().options].map((o) => o.textContent)).toEqual(['Any', 'en0', 'wg0'])
    expect([...iface().options].map((o) => o.value)).toEqual(['', 'en0', 'wg0'])
  })

  it('a_saved_interface_that_is_away_stays_selected', async () => {
    const { savePrivacy } = await open({ ...PRIVACY, interface: 'tun3', interface_up: false })
    expect(iface().value).toBe('tun3')
    expect([...iface().options].map((o) => o.value)).toEqual(['', 'en0', 'wg0', 'tun3'])
    save()
    await waitFor(() => expect(savePrivacy).toHaveBeenCalledTimes(1))
    expect(savePrivacy).toHaveBeenCalledWith({ ...WHOLE, interface: 'tun3' })
  })

  it('a_waiting_interface_shows_the_banner', async () => {
    await open({ ...PRIVACY, interface: 'tun3', interface_up: false })
    expect(screen.getByText('Waiting for tun3: no traffic until it is back')).toBeTruthy()
    cleanup()
    await open({ ...PRIVACY, interface: 'wg0', interface_up: true })
    expect(screen.queryByText(/Waiting for/)).toBeNull()
  })

  it('choosing_any_saves_null', async () => {
    const { savePrivacy } = await open({ ...PRIVACY, interface: 'wg0', interface_up: true })
    fireEvent.change(iface(), { target: { value: '' } })
    save()
    await waitFor(() => expect(savePrivacy).toHaveBeenCalledTimes(1))
    expect(savePrivacy).toHaveBeenCalledWith(WHOLE)
  })

  it('a_bad_source_shows_the_refusal_and_sends_nothing', async () => {
    const { savePrivacy } = await open()
    fireEvent.change(source(), { target: { value: 'lists/level1.p2p' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('Write a file path or an http or https address.')
    expect(savePrivacy).not.toHaveBeenCalled()
    expect(source().value).toBe('lists/level1.p2p')
  })

  it('a_server_refusal_is_shown', async () => {
    const { savePrivacy } = await open()
    savePrivacy.mockRejectedValueOnce(new ApiError(403, 'outside_roots', "Choose a file inside the server's allowed folders."))
    fireEvent.change(source(), { target: { value: '/etc/lists.p2p' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe("Choose a file inside the server's allowed folders.")
    expect(source().value).toBe('/etc/lists.p2p')
  })

  it('saved_and_bound_is_saved_and_reloaded', async () => {
    const { savePrivacy, settings, dirty } = await open()
    const line = 'Saved and bound, but the engine did not take all of it: peer exchange stays as it was'
    savePrivacy.mockRejectedValueOnce(new ApiError(500, 'privacy_not_applied', line))
    settings.mockResolvedValue(all({ ...PRIVACY, pex: false, interface: 'wg0', interface_up: true }))
    fireEvent.click(box('Peer exchange'))
    fireEvent.change(iface(), { target: { value: 'wg0' } })
    save()
    expect(await screen.findByText(line)).toBeTruthy()
    expect(screen.queryByRole('alert')).toBeNull()
    await waitFor(() => expect(settings).toHaveBeenCalledTimes(2))
    expect(iface().value).toBe('wg0')
    expect(box('Peer exchange').checked).toBe(false)
    expect(dirty()).toBe(false)
  })

  it('privacy_not_applied_without_saved_stays_a_failure', async () => {
    const { savePrivacy, settings, dirty } = await open()
    savePrivacy.mockRejectedValueOnce(new ApiError(500, 'privacy_not_applied', 'Not saved: the engine refused the change.'))
    fireEvent.change(iface(), { target: { value: 'wg0' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('Not saved: the engine refused the change.')
    expect(iface().value).toBe('wg0')
    expect(dirty()).toBe(true)
    expect(settings).toHaveBeenCalledTimes(1)
  })

  it('a_failed_save_keeps_what_was_typed', async () => {
    const { savePrivacy, dirty } = await open()
    savePrivacy.mockRejectedValueOnce(new ApiError(500, 'privacy_not_applied', 'The engine refused the change.'))
    fireEvent.click(box('DHT'))
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('The engine refused the change.')
    expect(box('DHT').checked).toBe(false)
    expect(dirty()).toBe(true)
  })

  it('interface_not_applied_is_saved_and_reloaded', async () => {
    const { savePrivacy, settings, dirty } = await open()
    const line = "Saved, but the engine could not apply it yet, so it sends nothing until it can. The engine's reason: no route"
    savePrivacy.mockRejectedValueOnce(new ApiError(500, 'interface_not_applied', line))
    settings.mockResolvedValue(all({ ...PRIVACY, interface: 'wg0', interface_up: false }))
    fireEvent.change(iface(), { target: { value: 'wg0' } })
    save()
    expect(await screen.findByText(line)).toBeTruthy()
    expect(screen.queryByRole('alert')).toBeNull()
    expect(await screen.findByText('Waiting for wg0: no traffic until it is back')).toBeTruthy()
    expect(iface().value).toBe('wg0')
    expect(dirty()).toBe(false)
  })

  it('an_edit_typed_while_saving_is_kept', async () => {
    const { savePrivacy, dirty } = await open()
    let answer: (value: ProductSettings) => void = () => {}
    savePrivacy.mockImplementationOnce(() => new Promise<ProductSettings>((resolve) => void (answer = resolve)))
    fireEvent.click(box('Peer exchange'))
    save()
    await waitFor(() => expect(savePrivacy).toHaveBeenCalledTimes(1))
    // Typed while the save is out.
    fireEvent.change(iface(), { target: { value: 'wg0' } })
    await act(async () => answer(all({ ...PRIVACY, pex: false })))
    expect(iface().value).toBe('wg0')
    expect(box('Peer exchange').checked).toBe(false)
    expect(dirty()).toBe(true)
    expect(screen.queryByText('Saved.')).toBeNull()
    // Chosen back to what was saved, nothing is unsaved: the answer is what is saved now.
    fireEvent.change(iface(), { target: { value: '' } })
    expect(dirty()).toBe(false)
  })

  it('a_double_submit_sends_once', async () => {
    const { savePrivacy } = await open()
    savePrivacy.mockImplementation(() => new Promise<ProductSettings>(() => {}))
    const form = iface().closest('form') as HTMLFormElement
    fireEvent.submit(form)
    fireEvent.submit(form)
    expect(savePrivacy).toHaveBeenCalledTimes(1)
  })

  it('server_text_is_shown_as_text', async () => {
    const hostile = '<img src=x onerror=alert(1)>'
    await open({
      ...PRIVACY,
      interfaces: [hostile],
      blocklist: '/srv/l.p2p',
      blocklist_state: { ...EMPTY_STATE, problem: `Can't load the blocklist: ${hostile}` },
    })
    expect([...iface().options].map((o) => o.textContent)).toContain(hostile)
    expect(screen.getByText(`Can't load the blocklist: ${hostile}`)).toBeTruthy()
    expect(document.querySelector('img')).toBeNull()
  })
})

describe('the blocklist', () => {
  it('update_now_reloads_and_shows_the_counts', async () => {
    const { updateBlocklist } = await open({ ...PRIVACY, blocklist: '/srv/l.p2p' })
    updateBlocklist.mockResolvedValueOnce(
      all({ ...PRIVACY, blocklist: '/srv/l.p2p', blocklist_state: { ranges: 1200, skipped: 3, updated_unix: 1, problem: null } }),
    )
    fireEvent.click(screen.getByRole('button', { name: 'Update now' }))
    expect(await screen.findByText('1200 ranges blocked')).toBeTruthy()
    expect(screen.getByText('3 lines skipped')).toBeTruthy()
    expect(updateBlocklist).toHaveBeenCalledTimes(1)
  })

  it('update_now_keeps_what_was_typed', async () => {
    const { updateBlocklist, dirty } = await open({ ...PRIVACY, blocklist: '/srv/l.p2p' })
    updateBlocklist.mockResolvedValueOnce(
      all({ ...PRIVACY, blocklist: '/srv/l.p2p', blocklist_state: { ranges: 5, skipped: 0, updated_unix: 1, problem: null } }),
    )
    fireEvent.click(box('DHT'))
    fireEvent.click(screen.getByRole('button', { name: 'Update now' }))
    await screen.findByText('5 ranges blocked')
    expect(box('DHT').checked).toBe(false)
    expect(dirty()).toBe(true)
  })

  it('a_blocklist_problem_is_shown', async () => {
    await open({
      ...PRIVACY,
      blocklist: '/srv/l.p2p',
      blocklist_state: { ranges: 10, skipped: 0, updated_unix: 1, problem: "Can't load the blocklist: no such file" },
    })
    expect(screen.getByText("Can't load the blocklist: no such file")).toBeTruthy()
    expect(screen.getByText('10 ranges blocked')).toBeTruthy()
  })

  it('update_now_on_an_old_server_affects_only_its_control', async () => {
    const { updateBlocklist, savePrivacy } = await open({ ...PRIVACY, blocklist: '/srv/l.p2p' })
    updateBlocklist.mockRejectedValueOnce(new ApiError(404, null, 'not found'))
    fireEvent.click(screen.getByRole('button', { name: 'Update now' }))
    expect(await screen.findByText(TOO_OLD)).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Update now' })).toBeNull()
    // The rest of the section still works.
    fireEvent.click(box('DHT'))
    save()
    await waitFor(() => expect(savePrivacy).toHaveBeenCalledTimes(1))
  })
})

describe('reading again', () => {
  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
  })
  afterEach(() => {
    vi.useRealTimers()
  })

  it('a_saved_source_is_read_again_until_it_settles', async () => {
    const { settings } = await open(PRIVACY, NO_PROXY, SLOW)
    // The save answers before the load: the first read still has the old state, the second the new.
    settings
      .mockResolvedValueOnce(all({ ...PRIVACY, blocklist: '/srv/l.p2p' }))
      .mockResolvedValue(all({ ...PRIVACY, blocklist: '/srv/l.p2p', blocklist_state: LOADED }))
    fireEvent.change(source(), { target: { value: '/srv/l.p2p' } })
    save()
    await screen.findByText('Saved.')
    await tick()
    expect(settings).toHaveBeenCalledTimes(2)
    expect(screen.queryByText('42 ranges blocked')).toBeNull()
    await tick()
    expect(await screen.findByText('42 ranges blocked')).toBeTruthy()
    expect(settings).toHaveBeenCalledTimes(3)
    await tick(5)
    // Settled: no more reads.
    expect(settings).toHaveBeenCalledTimes(3)
  })

  it('reading_again_stops_after_its_limit', async () => {
    const { settings } = await open(PRIVACY, NO_PROXY, SLOW)
    fireEvent.change(source(), { target: { value: '/srv/l.p2p' } })
    save()
    await screen.findByText('Saved.')
    await tick(SLOW.tries + 5)
    // One read on opening, then at most three while waiting for a load that never shows.
    expect(settings).toHaveBeenCalledTimes(1 + SLOW.tries)
  })

  it('a_save_that_keeps_the_source_reads_nothing_again', async () => {
    const { settings } = await open({ ...PRIVACY, blocklist: '/srv/l.p2p' }, NO_PROXY, SLOW)
    fireEvent.click(box('DHT'))
    save()
    await screen.findByText('Saved.')
    await tick(5)
    expect(settings).toHaveBeenCalledTimes(1)
  })

  it('the_reread_stops_when_the_section_closes', async () => {
    const { settings } = await open(PRIVACY, NO_PROXY, SLOW)
    fireEvent.change(source(), { target: { value: '/srv/l.p2p' } })
    save()
    await screen.findByText('Saved.')
    expect(vi.getTimerCount()).toBeGreaterThan(0)
    cleanup()
    // The pending read is cleared, not left to fire into a closed section.
    expect(vi.getTimerCount()).toBe(0)
    await tick(5)
    expect(settings).toHaveBeenCalledTimes(1)
  })

  it('a_reread_does_not_overwrite_what_is_being_typed', async () => {
    const { settings, dirty } = await open(PRIVACY, NO_PROXY, SLOW)
    settings.mockResolvedValue(all({ ...PRIVACY, blocklist: '/srv/l.p2p', blocklist_state: LOADED }))
    fireEvent.change(source(), { target: { value: '/srv/l.p2p' } })
    save()
    await screen.findByText('Saved.')
    fireEvent.change(source(), { target: { value: '/srv/other.p2p' } })
    await tick()
    expect(await screen.findByText('42 ranges blocked')).toBeTruthy()
    expect(settings).toHaveBeenCalledTimes(2)
    expect(source().value).toBe('/srv/other.p2p')
    expect(dirty()).toBe(true)
  })

  it('a_new_save_restarts_a_reread_that_has_not_settled', async () => {
    const { settings, savePrivacy } = await open(PRIVACY, NO_PROXY, { every: 10_000, tries: 10 })
    fireEvent.change(source(), { target: { value: '/srv/l.p2p' } })
    save()
    await screen.findByText('Saved.')
    await tick()
    expect(settings).toHaveBeenCalledTimes(2)
    // A second save that keeps the source, while the first load is still not seen: the reading goes on.
    fireEvent.click(box('DHT'))
    save()
    await waitFor(() => expect(savePrivacy).toHaveBeenCalledTimes(2))
    await screen.findByText('Saved.')
    settings.mockResolvedValue(all({ ...PRIVACY, blocklist: '/srv/l.p2p', blocklist_state: LOADED }))
    await tick()
    expect(await screen.findByText('42 ranges blocked')).toBeTruthy()
    expect(settings).toHaveBeenCalledTimes(3)
    await tick(10)
    // Settled: no more reads, and a later save that keeps the source reads nothing again.
    expect(settings).toHaveBeenCalledTimes(3)
    fireEvent.click(box('DHT'))
    save()
    await waitFor(() => expect(savePrivacy).toHaveBeenCalledTimes(3))
    await tick(10)
    expect(settings).toHaveBeenCalledTimes(3)
  })

  it('update_now_stops_an_older_reread', async () => {
    const { settings, updateBlocklist } = await open(PRIVACY, NO_PROXY, { every: 10_000, tries: 10 })
    // The load is slow: the reads after the save still have the old state.
    settings.mockResolvedValue(all({ ...PRIVACY, blocklist: '/srv/l.p2p' }))
    updateBlocklist.mockResolvedValue(all({ ...PRIVACY, blocklist: '/srv/l.p2p', blocklist_state: LOADED }))
    fireEvent.change(source(), { target: { value: '/srv/l.p2p' } })
    save()
    await screen.findByText('Saved.')
    await tick()
    expect(settings).toHaveBeenCalledTimes(2)
    fireEvent.click(screen.getByRole('button', { name: 'Update now' }))
    expect(await screen.findByText('42 ranges blocked')).toBeTruthy()
    await tick(10)
    expect(updateBlocklist).toHaveBeenCalledTimes(1)
    expect(settings).toHaveBeenCalledTimes(2)
  })

  it('update_now_keeps_reading_when_the_answer_is_stale', async () => {
    const { settings, updateBlocklist } = await open({ ...PRIVACY, blocklist: '/srv/l.p2p' }, NO_PROXY, SLOW)
    // The server stopped waiting for the load: the answer still has the old state, a later read the new.
    settings.mockResolvedValue(all({ ...PRIVACY, blocklist: '/srv/l.p2p', blocklist_state: LOADED }))
    fireEvent.click(screen.getByRole('button', { name: 'Update now' }))
    await waitFor(() => expect(updateBlocklist).toHaveBeenCalledTimes(1))
    await waitFor(() => expect((screen.getByRole('button', { name: 'Update now' }) as HTMLButtonElement).disabled).toBe(false))
    expect(screen.queryByText('42 ranges blocked')).toBeNull()
    await tick()
    expect(await screen.findByText('42 ranges blocked')).toBeTruthy()
    expect(screen.getByText('1 lines skipped')).toBeTruthy()
    await tick(5)
    expect(settings).toHaveBeenCalledTimes(2)
  })

  it('a_double_update_sends_once', async () => {
    const { updateBlocklist } = await open({ ...PRIVACY, blocklist: '/srv/l.p2p' }, NO_PROXY, SLOW)
    updateBlocklist.mockImplementation(() => new Promise<ProductSettings>(() => {}))
    const button = screen.getByRole('button', { name: 'Update now' })
    // Two clicks in the same tick, before the button can show it is busy.
    act(() => {
      button.click()
      button.click()
    })
    expect(updateBlocklist).toHaveBeenCalledTimes(1)
  })
})

describe('an old server', () => {
  it('an_old_server_shows_too_old', async () => {
    const client = { settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS }) } as unknown as Api
    render(<PrivacySection client={client} />)
    expect(await screen.findByText(TOO_OLD)).toBeTruthy()
  })

  it('a_404_on_load_shows_too_old', async () => {
    const client = { settings: () => Promise.reject(new ApiError(404, null, 'not found')) } as unknown as Api
    render(<PrivacySection client={client} />)
    expect(await screen.findByText(TOO_OLD)).toBeTruthy()
  })

  it('a_404_on_save_leaves_nothing_unsaved', async () => {
    const { savePrivacy, dirty } = await open()
    savePrivacy.mockRejectedValueOnce(new ApiError(404, null, 'not found'))
    fireEvent.click(box('DHT'))
    expect(dirty()).toBe(true)
    save()
    await screen.findByText(TOO_OLD)
    expect(dirty()).toBe(false)
  })
})
