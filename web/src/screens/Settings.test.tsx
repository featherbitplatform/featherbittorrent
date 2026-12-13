// @vitest-environment jsdom
/**
 * The Settings page: one section at a time, a list on the left, and the question asked before
 * leaving a section that holds changes.
 *
 * @module screens/Settings.test
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { installDialogShim } from '../dialog-shim'
import { LAST_SECTION_KEY } from '../components/settings/sections'
import type { Api } from '../api/client'

vi.mock('../components/settings/Devices', () => ({ default: () => <div>devices body</div> }))

import { Settings } from './Settings'

installDialogShim()

const SPEED = { download_kib: 100, upload_kib: null, active_downloads: 3, active_seeds: 5, active_total: 500 }

function fakeClient() {
  const saveSpeed = vi.fn((speed: typeof SPEED) =>
    Promise.resolve({ speed, downloads: {} as never }),
  )
  const client = {
    settings: () => Promise.resolve({ speed: { ...SPEED }, downloads: {} }),
    saveSpeed,
  } as unknown as Api
  return { client, saveSpeed }
}

beforeEach(() => {
  window.localStorage.clear()
  // These tests are about the Speed section; Downloads opens first on a fresh page.
  window.localStorage.setItem(LAST_SECTION_KEY, 'speed')
})
afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

async function open(props: { section?: string | null } = {}) {
  const fake = fakeClient()
  const onBack = vi.fn()
  render(<Settings client={fake.client} onBack={onBack} {...props} />)
  await screen.findByDisplayValue('100')
  return { ...fake, onBack }
}

const list = () => screen.getByRole('navigation', { name: 'Settings sections' })
const pick = (name: string) => fireEvent.click(within(list()).getByRole('button', { name }))
const downloadField = () => screen.getByLabelText('Download limit KiB/s') as HTMLInputElement

it('shows_one_section_at_a_time', async () => {
  await open()
  expect(screen.getByLabelText('Download limit KiB/s')).toBeTruthy()
  expect(screen.getByLabelText('Active total')).toBeTruthy()
  expect(screen.queryByText('devices body')).toBeNull()
  expect(screen.queryByRole('heading', { name: 'Keyboard shortcuts' })).toBeNull()
  expect(screen.getByRole('heading', { name: 'Speed', level: 2 })).toBeTruthy()
  expect(within(list()).getByRole('button', { name: 'Speed' }).getAttribute('aria-current')).toBe('page')
  pick('Devices')
  expect(screen.getByText('devices body')).toBeTruthy()
  expect(screen.queryByLabelText('Download limit KiB/s')).toBeNull()
})

it('the_proxy_section_is_the_proxy_form', async () => {
  const { client } = fakeClient()
  const none = { type: 'none', host: '', port: 0, username: null, password_saved: false, password_storage: 'config_file' }
  ;(client as unknown as { settings: () => Promise<unknown> }).settings = () =>
    Promise.resolve({ speed: { ...SPEED }, downloads: {}, proxy: none })
  ;(client as unknown as { proxyState: () => Promise<unknown> }).proxyState = () => Promise.resolve({ state: 'off' })
  render(<Settings client={client} onBack={() => {}} section="proxy" />)
  expect(await screen.findByLabelText('Proxy type')).toBeTruthy()
})

it('the_seeding_section_is_the_seeding_form', async () => {
  const { client } = fakeClient()
  const seeding = { ratio: 1.5, minutes: 60, action: 'pause' }
  ;(client as unknown as { settings: () => Promise<unknown> }).settings = () =>
    Promise.resolve({ speed: { ...SPEED }, downloads: {}, seeding })
  render(<Settings client={client} onBack={() => {}} section="seeding" />)
  expect(await screen.findByLabelText('Stop seeding at ratio')).toBeTruthy()
  expect(screen.getByLabelText('Stop seeding after minutes')).toBeTruthy()
  expect(screen.getByLabelText('When a limit is reached')).toBeTruthy()
})

it('the_connection_section_is_the_connection_form', async () => {
  const { client } = fakeClient()
  const connection = {
    listen_port: 6881, port_in_use: 6881, random_port: false, upnp: true, natpmp: true,
    max_connections: 200, max_connections_per_torrent: 50, encryption: 'preferred', incoming_off_for_proxy: false,
  }
  ;(client as unknown as { settings: () => Promise<unknown> }).settings = () =>
    Promise.resolve({ speed: { ...SPEED }, downloads: {}, connection })
  render(<Settings client={client} onBack={() => {}} section="connection" />)
  expect(await screen.findByLabelText('Listening port')).toBeTruthy()
  expect(screen.getByRole('heading', { name: 'Connection', level: 2 })).toBeTruthy()
})

it('the_privacy_section_is_the_privacy_form', async () => {
  const { client } = fakeClient()
  const privacy = {
    dht: true, pex: true, lsd: true, interface: null, blocklist: null,
    forced_off: { dht: false, pex: false, lsd: false }, interface_up: null, interfaces: [],
    blocklist_state: { ranges: 0, skipped: 0, updated_unix: null, problem: null },
  }
  ;(client as unknown as { settings: () => Promise<unknown> }).settings = () =>
    Promise.resolve({ speed: { ...SPEED }, downloads: {}, privacy })
  render(<Settings client={client} onBack={() => {}} section="privacy" />)
  expect(await screen.findByLabelText('Network interface')).toBeTruthy()
  expect(screen.getByRole('heading', { name: 'Privacy', level: 2 })).toBeTruthy()
})

const ADVANCED = { cache_size_mib: 32, recheck_on_completion: false, preallocate: false }

it('the_advanced_section_is_the_advanced_form', async () => {
  const { client } = fakeClient()
  ;(client as unknown as { settings: () => Promise<unknown> }).settings = () =>
    Promise.resolve({ speed: { ...SPEED }, downloads: {}, advanced: ADVANCED })
  render(<Settings client={client} onBack={() => {}} section="advanced" />)
  expect(await screen.findByLabelText('Disk cache MiB')).toBeTruthy()
  expect(screen.getByLabelText('Check files again when a download completes')).toBeTruthy()
  expect(screen.getByLabelText('Reserve disk space for new torrents')).toBeTruthy()
  expect(screen.getByRole('heading', { name: 'Advanced', level: 2 })).toBeTruthy()
  // The player is the terminal client's: the web page has no field for it.
  expect(screen.queryByText(/Player/)).toBeNull()
})

it('leaving_advanced_with_unsaved_changes_asks', async () => {
  const { client } = fakeClient()
  const saveAdvanced = vi.fn()
  ;(client as unknown as { settings: () => Promise<unknown> }).settings = () =>
    Promise.resolve({ speed: { ...SPEED }, downloads: {}, advanced: ADVANCED })
  ;(client as unknown as { saveAdvanced: unknown }).saveAdvanced = saveAdvanced
  render(<Settings client={client} onBack={() => {}} section="advanced" />)
  const cache = (await screen.findByLabelText('Disk cache MiB')) as HTMLInputElement
  fireEvent.change(cache, { target: { value: '64' } })
  pick('Devices')
  expect(screen.getByText('You have unsaved changes in Advanced.')).toBeTruthy()
  fireEvent.click(screen.getByRole('button', { name: 'Discard changes' }))
  expect(screen.getByText('devices body')).toBeTruthy()
  expect(saveAdvanced).not.toHaveBeenCalled()
  pick('Advanced')
  await waitFor(() => expect((screen.getByLabelText('Disk cache MiB') as HTMLInputElement).value).toBe('32'))
})

it('the_updates_section_is_listed_only_when_the_server_has_it', async () => {
  // A server that answers the `updates` section: the section is listed and opens its form.
  const { client } = fakeClient()
  const updates = { check: false, version: '0.5.8', available: null }
  ;(client as unknown as { settings: () => Promise<unknown> }).settings = () =>
    Promise.resolve({ speed: { ...SPEED }, downloads: {}, updates })
  render(<Settings client={client} onBack={vi.fn()} />)
  await screen.findByLabelText('Download limit KiB/s')
  await waitFor(() => expect(within(list()).getByRole('button', { name: 'Updates' })).toBeTruthy())
  pick('Updates')
  expect(await screen.findByLabelText('Check for updates automatically')).toBeTruthy()
  expect(screen.getByRole('heading', { name: 'Updates', level: 2 })).toBeTruthy()
  cleanup()

  // An older server's answer has no `updates`: the section is never listed, and the remembered
  // `updates` section falls back to the first listed one when the page opens.
  render(<Settings client={fakeClient().client} onBack={vi.fn()} />)
  expect(await screen.findByRole('heading', { name: 'Downloads', level: 2 })).toBeTruthy()
  expect(within(list()).queryByRole('button', { name: 'Updates' })).toBeNull()
})

it('arrow_keys_move_and_focus_the_heading', async () => {
  await open()
  const speed = within(list()).getByRole('button', { name: 'Speed' })
  speed.focus()
  expect(speed.tabIndex).toBe(0)
  expect(within(list()).getByRole('button', { name: 'Proxy' }).tabIndex).toBe(-1)
  fireEvent.keyDown(speed, { key: 'ArrowDown' })
  const proxy = within(list()).getByRole('button', { name: 'Proxy' })
  expect(proxy.getAttribute('aria-current')).toBe('page')
  expect(screen.getByRole('heading', { name: 'Proxy', level: 2 })).toBeTruthy()
  // Arrow keys keep the focus on the list, so the next arrow press goes on from there.
  expect(document.activeElement, 'an arrow key pulled the focus out of the list').toBe(proxy)
  fireEvent.keyDown(list(), { key: 'End' })
  expect(screen.getByRole('heading', { name: 'Keyboard shortcuts', level: 2 })).toBeTruthy()
  expect(document.activeElement).toBe(within(list()).getByRole('button', { name: 'Keyboard shortcuts' }))
  fireEvent.keyDown(list(), { key: 'Home' })
  expect(screen.getByRole('heading', { name: 'Downloads', level: 2 })).toBeTruthy()
  fireEvent.keyDown(list(), { key: 'ArrowUp' })
  expect(screen.getByRole('heading', { name: 'Downloads', level: 2 }), 'moved past the first section').toBeTruthy()
  // Enter or Space on the focused button is a click, which moves the focus on to the section's heading.
  const focused = document.activeElement as HTMLElement
  expect(focused).toBe(within(list()).getByRole('button', { name: 'Downloads' }))
  fireEvent.click(focused)
  expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Downloads', level: 2 }))
})

it('jump_to_select_on_phone_width', async () => {
  await open()
  const jump = screen.getByLabelText('Jump to') as HTMLSelectElement
  expect(jump.tagName).toBe('SELECT')
  // The list is hidden under the sm breakpoint and the menu shown there, by class.
  expect(list().className).toContain('sm:flex')
  expect(jump.className).toContain('sm:hidden')
  fireEvent.change(jump, { target: { value: 'devices' } })
  expect(screen.getByText('devices body')).toBeTruthy()
  expect(jump.value).toBe('devices')
})

it('back_to_torrents_is_always_present', async () => {
  const { onBack } = await open()
  fireEvent.click(screen.getByRole('button', { name: 'Back to torrents' }))
  expect(onBack).toHaveBeenCalledTimes(1)
  pick('Devices')
  expect(screen.getByRole('button', { name: 'Back to torrents' })).toBeTruthy()
})

it('leaving_with_unsaved_changes_asks', async () => {
  const { saveSpeed } = await open()
  fireEvent.change(downloadField(), { target: { value: '999' } })
  pick('Devices')
  expect(screen.getByText('You have unsaved changes in Speed.')).toBeTruthy()
  expect(screen.queryByText('devices body'), 'left before the answer').toBeNull()
  fireEvent.click(screen.getByRole('button', { name: 'Discard changes' }))
  expect(screen.getByText('devices body')).toBeTruthy()
  expect(saveSpeed, 'Discard must not save').not.toHaveBeenCalled()
  // Coming back shows what the server holds, not the draft.
  pick('Speed')
  await waitFor(() => expect(downloadField().value).toBe('100'))
  expect(screen.queryByText(/You have unsaved changes/)).toBeNull()
})

it('back_to_torrents_with_unsaved_changes_asks', async () => {
  const { onBack } = await open()
  fireEvent.change(downloadField(), { target: { value: '999' } })
  fireEvent.click(screen.getByRole('button', { name: 'Back to torrents' }))
  expect(screen.getByText('You have unsaved changes in Speed.')).toBeTruthy()
  expect(onBack).not.toHaveBeenCalled()
  fireEvent.click(screen.getByRole('button', { name: 'Discard changes' }))
  expect(onBack).toHaveBeenCalledTimes(1)
})

it('escape_closes_the_question_and_stays', async () => {
  await open()
  fireEvent.change(downloadField(), { target: { value: '999' } })
  pick('Devices')
  const dialog = document.querySelector('dialog')!
  fireEvent(dialog, new Event('cancel', { cancelable: true }))
  await waitFor(() => expect(screen.queryByText(/You have unsaved changes/)).toBeNull())
  expect(downloadField().value, 'the draft was lost').toBe('999')
  expect(screen.queryByText('devices body')).toBeNull()
})

it('save_changes_from_the_prompt_saves_then_moves', async () => {
  const { saveSpeed } = await open()
  fireEvent.change(downloadField(), { target: { value: '999' } })
  pick('Devices')
  fireEvent.click(screen.getByRole('button', { name: 'Save changes' }))
  await screen.findByText('devices body')
  expect(saveSpeed).toHaveBeenCalledWith({ ...SPEED, download_kib: 999 })
})

it('a_refused_save_from_the_prompt_stays_on_the_section', async () => {
  const { client, saveSpeed } = await open()
  void client
  saveSpeed.mockRejectedValueOnce(new Error('no'))
  fireEvent.change(screen.getByLabelText('Active seeds'), { target: { value: '99' } })
  pick('Devices')
  fireEvent.click(screen.getByRole('button', { name: 'Save changes' }))
  await waitFor(() => expect(screen.queryByText(/You have unsaved changes/)).toBeNull())
  expect(screen.queryByText('devices body')).toBeNull()
  expect(await screen.findByRole('alert')).toBeTruthy()
})

it('opens_on_last_used_section', async () => {
  window.localStorage.setItem(LAST_SECTION_KEY, 'devices')
  render(<Settings client={fakeClient().client} onBack={vi.fn()} />)
  expect(screen.getByText('devices body')).toBeTruthy()
  cleanup()
  // A link wins over the memory.
  render(<Settings client={fakeClient().client} onBack={vi.fn()} section="settings-server" />)
  await screen.findByLabelText('Download limit KiB/s')
})

it('choosing_a_section_remembers_it_and_storage_failing_changes_nothing', async () => {
  await open()
  pick('Devices')
  expect(window.localStorage.getItem(LAST_SECTION_KEY)).toBe('devices')
  cleanup()
  vi.stubGlobal('localStorage', {
    getItem: () => {
      throw new Error('blocked')
    },
    setItem: () => {
      throw new Error('blocked')
    },
  })
  // With nothing remembered the page opens on Downloads.
  render(<Settings client={fakeClient().client} onBack={vi.fn()} />)
  await screen.findByRole('heading', { name: 'Downloads', level: 2 })
  pick('Devices')
  expect(screen.getByText('devices body')).toBeTruthy()
})
