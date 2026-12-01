// @vitest-environment jsdom
/**
 * The Connection section of Settings: the port, the forwarding switches, the two peer limits and the
 * encryption policy.
 *
 * @module components/settings/ConnectionSection.test
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { ReactNode } from 'react'
import ConnectionSection from './ConnectionSection'
import { SectionDirtyContext } from './useSectionDirty'
import type { DirtyEntry } from './useSectionDirty'
import { TOO_OLD } from './SpeedSection'
import { ApiError } from '../../api/client'
import type { Api, ConnectionChange, ConnectionSettings, ProductSettings } from '../../api/client'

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

const CONNECTION: ConnectionSettings = {
  listen_port: 6881,
  port_in_use: 6881,
  random_port: false,
  upnp: true,
  natpmp: false,
  max_connections: 200,
  max_connections_per_torrent: 50,
  encryption: 'preferred',
  incoming_off_for_proxy: false,
}

const LOADED: ConnectionChange = {
  listen_port: 6881,
  random_port: false,
  upnp: true,
  natpmp: false,
  max_connections: 200,
  max_connections_per_torrent: 50,
  encryption: 'preferred',
}

function all(connection: ConnectionSettings): ProductSettings {
  return { speed: SPEED, downloads: DOWNLOADS, connection }
}

function make(connection: ConnectionSettings) {
  const settings = vi.fn((): Promise<ProductSettings> => Promise.resolve(all(connection)))
  const saveConnection = vi.fn(
    (change: ConnectionChange): Promise<ProductSettings> =>
      Promise.resolve(all({ ...connection, ...change, port_in_use: change.listen_port })),
  )
  const client = { settings, saveConnection } as unknown as Api
  return { client, settings, saveConnection }
}

/** Renders the section inside a dirty registry, so a test can ask what the page would ask. */
async function open(connection: ConnectionSettings = CONNECTION) {
  const made = make(connection)
  let entry: (() => DirtyEntry) | null = null
  const registry = { register: (next: (() => DirtyEntry) | null) => void (entry = next) }
  const Wrap = ({ children }: { children: ReactNode }) => (
    <SectionDirtyContext.Provider value={registry}>{children}</SectionDirtyContext.Provider>
  )
  render(<ConnectionSection client={made.client} />, { wrapper: Wrap })
  await screen.findByLabelText('Listening port')
  return { ...made, dirty: () => entry!().dirty }
}

const field = (label: string) => screen.getByLabelText(label) as HTMLInputElement
const box = (name: string) => screen.getByRole('checkbox', { name }) as HTMLInputElement
const encryption = () => screen.getByLabelText('Encryption') as HTMLSelectElement
const save = () => fireEvent.click(screen.getByRole('button', { name: 'Save' }))

describe('the form', () => {
  it('connection_section_loads_and_saves', async () => {
    const { saveConnection } = await open()
    expect(field('Listening port').value).toBe('6881')
    expect(box('Use a random port on each start').checked).toBe(false)
    expect(box('Forward the port with UPnP').checked).toBe(true)
    expect(box('Forward the port with NAT-PMP').checked).toBe(false)
    expect(field('Maximum connections').value).toBe('200')
    expect(field('Maximum connections per torrent').value).toBe('50')
    expect(encryption().value).toBe('preferred')
    expect([...encryption().options].map((o) => o.textContent)).toEqual(['Preferred', 'Forced', 'Disabled'])
    expect(screen.queryByText(/Port in use now/)).toBeNull()
    fireEvent.change(field('Listening port'), { target: { value: '51413' } })
    fireEvent.click(box('Forward the port with NAT-PMP'))
    fireEvent.change(field('Maximum connections'), { target: { value: '300' } })
    fireEvent.change(field('Maximum connections per torrent'), { target: { value: '80' } })
    fireEvent.change(encryption(), { target: { value: 'forced' } })
    save()
    await waitFor(() => expect(saveConnection).toHaveBeenCalledTimes(1))
    expect(saveConnection).toHaveBeenCalledWith({
      listen_port: 51413,
      random_port: false,
      upnp: true,
      natpmp: true,
      max_connections: 300,
      max_connections_per_torrent: 80,
      encryption: 'forced',
    })
    expect(await screen.findByText('Saved.')).toBeTruthy()
  })

  it('the_port_in_use_shows_when_it_differs_from_the_saved_port', async () => {
    await open({ ...CONNECTION, random_port: true, port_in_use: 49999 })
    expect(screen.getByText('Port in use now: 49999')).toBeTruthy()
  })

  it('a_port_in_use_refusal_is_shown', async () => {
    const { saveConnection, dirty } = await open()
    saveConnection.mockRejectedValueOnce(
      new ApiError(400, 'invalid_setting', "Can't listen on port 51413: Address already in use"),
    )
    fireEvent.change(field('Listening port'), { target: { value: '51413' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe("Can't listen on port 51413: Address already in use")
    expect(field('Listening port').value).toBe('51413')
    expect(dirty()).toBe(true)
  })

  it('the_proxy_note_shows_when_incoming_is_off', async () => {
    await open({ ...CONNECTION, incoming_off_for_proxy: true })
    expect(screen.getByText('While a proxy is set, incoming connections and port forwarding are off.')).toBeTruthy()
    cleanup()
    await open()
    expect(screen.queryByText(/While a proxy is set/)).toBeNull()
  })

  it('a_bad_field_shows_the_refusal_and_sends_nothing', async () => {
    const { saveConnection } = await open()
    fireEvent.change(field('Listening port'), { target: { value: '0' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('The port must be a number from 1 to 65535.')
    fireEvent.change(field('Listening port'), { target: { value: '1e3' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('The port must be a number from 1 to 65535.')
    fireEvent.change(field('Listening port'), { target: { value: '6881' } })
    fireEvent.change(field('Maximum connections'), { target: { value: '1' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('Maximum connections must be from 2 to 10000.')
    fireEvent.change(field('Maximum connections'), { target: { value: '40' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe(
      'Connections per torrent must be from 1 to the maximum connections.',
    )
    expect(saveConnection).not.toHaveBeenCalled()
    expect(field('Maximum connections').value).toBe('40')
  })

  it('an_untouched_form_saves_what_was_loaded', async () => {
    const { saveConnection } = await open({ ...CONNECTION, random_port: true, port_in_use: 50000, encryption: 'disabled' })
    save()
    await waitFor(() => expect(saveConnection).toHaveBeenCalledTimes(1))
    expect(saveConnection).toHaveBeenCalledWith({ ...LOADED, random_port: true, encryption: 'disabled' })
  })

  it('a_double_submit_sends_once', async () => {
    const { saveConnection } = await open()
    saveConnection.mockImplementation(() => new Promise<ProductSettings>(() => {}))
    const form = field('Listening port').closest('form') as HTMLFormElement
    fireEvent.submit(form)
    fireEvent.submit(form)
    expect(saveConnection).toHaveBeenCalledTimes(1)
  })

  it('a_failed_save_keeps_what_was_typed', async () => {
    const { saveConnection, dirty } = await open()
    saveConnection.mockRejectedValueOnce(new ApiError(500, 'connection_not_applied', 'The engine refused the limits.'))
    fireEvent.change(field('Maximum connections'), { target: { value: '500' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('The engine refused the limits.')
    expect(field('Maximum connections').value).toBe('500')
    expect(screen.queryByText('Saved.')).toBeNull()
    expect(dirty()).toBe(true)
  })

  it('interface_not_applied_is_saved_and_reloaded', async () => {
    const { saveConnection, settings, dirty } = await open()
    const line = "Saved, but the engine could not apply it yet, so it sends nothing until it can. The engine's reason: no address"
    saveConnection.mockRejectedValueOnce(new ApiError(500, 'interface_not_applied', line))
    settings.mockResolvedValueOnce(all({ ...CONNECTION, listen_port: 7000, port_in_use: null }))
    fireEvent.change(field('Listening port'), { target: { value: '7000' } })
    save()
    expect(await screen.findByText(line)).toBeTruthy()
    expect(screen.queryByRole('alert')).toBeNull()
    await waitFor(() => expect(settings).toHaveBeenCalledTimes(2))
    expect(field('Listening port').value).toBe('7000')
    expect(dirty()).toBe(false)
  })

  it('an_edit_typed_while_saving_is_kept', async () => {
    const { saveConnection, dirty } = await open()
    let answer: (value: ProductSettings) => void = () => {}
    saveConnection.mockImplementationOnce(() => new Promise<ProductSettings>((resolve) => void (answer = resolve)))
    fireEvent.change(field('Listening port'), { target: { value: '7000' } })
    save()
    await waitFor(() => expect(saveConnection).toHaveBeenCalledTimes(1))
    // Typed while the save is out.
    fireEvent.change(field('Maximum connections'), { target: { value: '400' } })
    await act(async () => answer(all({ ...CONNECTION, listen_port: 7000, port_in_use: 7000 })))
    expect(field('Maximum connections').value).toBe('400')
    expect(field('Listening port').value).toBe('7000')
    expect(dirty()).toBe(true)
    expect(screen.queryByText('Saved.')).toBeNull()
    // Typed back to what was saved, nothing is unsaved: the answer is what is saved now.
    fireEvent.change(field('Maximum connections'), { target: { value: '200' } })
    expect(dirty()).toBe(false)
  })

  it('connection_not_applied_saved_and_bound_is_a_kept_save', async () => {
    const { saveConnection, settings, dirty } = await open()
    const line = 'Saved and bound, but the engine did not take all of it: too many peers'
    saveConnection.mockRejectedValueOnce(new ApiError(500, 'connection_not_applied', line))
    settings.mockResolvedValueOnce(all({ ...CONNECTION, max_connections: 300 }))
    fireEvent.change(field('Maximum connections'), { target: { value: '300' } })
    save()
    expect(await screen.findByText(line)).toBeTruthy()
    expect(screen.queryByRole('alert')).toBeNull()
    await waitFor(() => expect(settings).toHaveBeenCalledTimes(2))
    expect(field('Maximum connections').value).toBe('300')
    expect(dirty()).toBe(false)
  })

  it('connection_not_applied_without_saved_is_a_failure', async () => {
    const { saveConnection, dirty } = await open()
    const line = 'The engine did not take the connection settings: too many peers'
    saveConnection.mockRejectedValueOnce(new ApiError(500, 'connection_not_applied', line))
    fireEvent.change(field('Maximum connections'), { target: { value: '300' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe(line)
    expect(dirty()).toBe(true)
  })

  it('a_late_reload_does_not_overwrite_new_edits', async () => {
    const { saveConnection, settings, dirty } = await open()
    const line = "Saved, but the engine could not apply it yet, so it sends nothing until it can. The engine's reason: no address"
    saveConnection.mockRejectedValueOnce(new ApiError(500, 'interface_not_applied', line))
    let answer: (value: ProductSettings) => void = () => {}
    settings.mockImplementationOnce(() => new Promise<ProductSettings>((resolve) => (answer = resolve)))
    fireEvent.change(field('Listening port'), { target: { value: '7000' } })
    save()
    expect(await screen.findByText(line)).toBeTruthy()
    await waitFor(() => expect(settings).toHaveBeenCalledTimes(2))
    // Typed while the read is out: the read answers after it and must not take it back.
    fireEvent.change(field('Listening port'), { target: { value: '7001' } })
    await act(async () => answer(all({ ...CONNECTION, listen_port: 7000, port_in_use: 6881 })))
    expect(field('Listening port').value).toBe('7001')
    expect(dirty()).toBe(true)
    // The engine facts from the read are still taken in.
    expect(screen.getByText('Port in use now: 6881')).toBeTruthy()
  })

  it('an_unknown_encryption_reads_as_preferred', async () => {
    await open({ ...CONNECTION, encryption: 'bogus' as never })
    expect(encryption().value).toBe('preferred')
  })
})

describe('an old server', () => {
  it('an_old_server_shows_too_old', async () => {
    const client = { settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS }) } as unknown as Api
    render(<ConnectionSection client={client} />)
    expect(await screen.findByText(TOO_OLD)).toBeTruthy()
  })

  it('a_404_on_load_shows_too_old', async () => {
    const client = { settings: () => Promise.reject(new ApiError(404, null, 'not found')) } as unknown as Api
    render(<ConnectionSection client={client} />)
    expect(await screen.findByText(TOO_OLD)).toBeTruthy()
  })

  it('a_404_on_save_leaves_nothing_unsaved', async () => {
    const { saveConnection, dirty } = await open()
    saveConnection.mockRejectedValueOnce(new ApiError(404, null, 'not found'))
    fireEvent.change(field('Listening port'), { target: { value: '7000' } })
    expect(dirty()).toBe(true)
    save()
    await screen.findByText(TOO_OLD)
    expect(dirty()).toBe(false)
  })
})
