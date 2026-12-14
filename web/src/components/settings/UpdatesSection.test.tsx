// @vitest-environment jsdom
/**
 * The Updates section: the switch saved at once on change, the running version as the server's text,
 * and the notice with its checked link when an update is known.
 *
 * @module components/settings/UpdatesSection.test
 */
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ApiError } from '../../api/client'
import type { Api, AvailableUpdate, ProductSettings, UpdatesSettings } from '../../api/client'
import UpdatesSection from './UpdatesSection'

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

const GOOD_URL = 'https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0'
const LATEST = 'https://github.com/featherbitplatform/featherbittorrent/releases/latest'

/** A settings body of the shape the server's real route answers, the updates section as the test says. */
function body(updates: UpdatesSettings | undefined): ProductSettings {
  return { speed: SPEED, downloads: DOWNLOADS, ...(updates === undefined ? {} : { updates }) }
}

type SaveUpdates = ReturnType<typeof vi.fn>

function make(updates: UpdatesSettings | undefined, saveUpdates: SaveUpdates) {
  const client = {
    settings: () => Promise.resolve(body(updates)),
    saveUpdates,
  } as unknown as Api
  return { client, saveUpdates }
}

const switchBox = (): HTMLInputElement =>
  screen.getByLabelText('Check for updates automatically') as HTMLInputElement

async function open(
  updates: UpdatesSettings | undefined,
  saveUpdates: SaveUpdates = vi.fn(() => Promise.resolve(body(updates))),
) {
  const made = make(updates, saveUpdates)
  render(<UpdatesSection client={made.client} />)
  await screen.findByLabelText('Check for updates automatically')
  return made
}

describe('the section', () => {
  it('shows_the_switch_as_the_server_has_it', async () => {
    await open({ check: true, version: '0.5.8', available: null })
    expect(switchBox().checked, 'a server with the switch on showed it off').toBe(true)
    expect(screen.getByText('Version 0.5.8'), 'the running version is missing').toBeTruthy()
    cleanup()

    await open({ check: false, version: '0.5.8', available: null })
    expect(switchBox().checked, 'a server with the switch off showed it on').toBe(false)
    expect(screen.getByText('Version 0.5.8')).toBeTruthy()

    cleanup()
    // A server that never answered: the switch is off until a person says otherwise.
    await open({ check: null, version: '0.5.8', available: null })
    expect(switchBox().checked).toBe(false)
  })

  it('toggling_saves_at_once', async () => {
    const saveUpdates = vi.fn(() =>
      Promise.resolve(body({ check: true, version: '0.5.8', available: null })),
    )
    await open({ check: false, version: '0.5.8', available: null }, saveUpdates)
    fireEvent.click(switchBox())
    await waitFor(() => expect(saveUpdates).toHaveBeenCalledTimes(1))
    expect(saveUpdates, 'the switch was not saved at once').toHaveBeenCalledWith(true)
    // A toggle, not a form: there is no Save button to press.
    expect(screen.queryByRole('button', { name: 'Save' })).toBeNull()
    await waitFor(() => expect(switchBox().checked, 'the switch did not show the saved answer').toBe(true))
  })

  it('a_failed_save_puts_the_switch_back_and_says_why', async () => {
    const saveUpdates = vi.fn(() => Promise.resolve(body({ check: true, version: '0.5.8', available: null })))
    await open({ check: false, version: '0.5.8', available: null }, saveUpdates)
    saveUpdates.mockRejectedValueOnce(new ApiError(500, null, 'the config could not be written'))
    fireEvent.click(switchBox())
    expect(
      await screen.findByText('the config could not be written'),
      'the refusal was not shown',
    ).toBeTruthy()
    await waitFor(() => expect(switchBox().checked, 'the switch stayed on after the refusal').toBe(false))
    // The next click starts over: a click the server takes saves and shows.
    saveUpdates.mockResolvedValueOnce(body({ check: true, version: '0.5.8', available: null }))
    fireEvent.click(switchBox())
    await waitFor(() => expect(switchBox().checked).toBe(true))
    expect(screen.queryByText('the config could not be written')).toBeNull()
  })

  it('shows_the_notice_and_a_checked_link', async () => {
    const available: AvailableUpdate = { version: '0.6.0', url: 'https://evil.example/x' }
    await open({ check: true, version: '0.5.8', available })
    expect(
      await screen.findByText('Version 0.6.0 is available.'),
      'the notice is missing for a known update',
    ).toBeTruthy()
    const link = screen.getByRole('link', { name: 'Download' })
    expect(link.getAttribute('href'), 'a server address reached the href unjudged').toBe(LATEST)
    expect(link.getAttribute('target'), 'the link does not open in a new tab').toBe('_blank')
    expect(link.getAttribute('rel'), 'the new tab keeps a reference back').toBe('noopener noreferrer')
    cleanup()

    // A plain release page is kept as the server spelled it.
    await open({ check: true, version: '0.5.8', available: { version: '0.6.0', url: GOOD_URL } })
    expect(screen.getByText('Version 0.6.0 is available.')).toBeTruthy()
    expect(screen.getByRole('link', { name: 'Download' }).getAttribute('href')).toBe(GOOD_URL)
  })

  it('no_notice_without_an_update', async () => {
    await open({ check: true, version: '0.5.8', available: null })
    expect(screen.queryByText(/is available/), 'a notice showed without an update').toBeNull()
    expect(screen.queryByRole('link', { name: 'Download' })).toBeNull()
  })

  it('an_old_server_says_too_old', async () => {
    // An answer without the updates object: the section says so and shows nothing else.
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS }),
    } as unknown as Api
    render(<UpdatesSection client={client} />)
    expect(await screen.findByText(/too old to change its settings/)).toBeTruthy()
    expect(screen.queryByLabelText('Check for updates automatically')).toBeNull()
  })
})