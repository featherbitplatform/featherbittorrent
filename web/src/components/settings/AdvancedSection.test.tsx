// @vitest-environment jsdom
/**
 * The Advanced section of Settings: the disk cache and the two disk switches.
 *
 * @module components/settings/AdvancedSection.test
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import AdvancedSection from './AdvancedSection'
import { SectionDirtyContext } from './useSectionDirty'
import type { DirtyEntry } from './useSectionDirty'
import type { ReactNode } from 'react'
import { ApiError } from '../../api/client'
import type { AdvancedSettings, Api, ProductSettings } from '../../api/client'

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

const ADVANCED: AdvancedSettings = { cache_size_mib: 32, recheck_on_completion: false, preallocate: true }

const BAD_CACHE = 'The disk cache must be from 0 to 16384 MiB.'

function make(advanced: AdvancedSettings) {
  const saveAdvanced = vi.fn((change: AdvancedSettings): Promise<ProductSettings> =>
    Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, advanced: change }),
  )
  const client = {
    settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, advanced }),
    saveAdvanced,
  } as unknown as Api
  return { client, saveAdvanced }
}

const cacheField = () => screen.getByLabelText('Disk cache MiB') as HTMLInputElement
const recheckBox = () => screen.getByLabelText('Check files again when a download completes') as HTMLInputElement
const preallocateBox = () => screen.getByLabelText('Reserve disk space for new torrents') as HTMLInputElement
const save = () => fireEvent.click(screen.getByRole('button', { name: 'Save' }))

async function open(advanced: AdvancedSettings) {
  const made = make(advanced)
  render(<AdvancedSection client={made.client} />)
  await screen.findByLabelText('Disk cache MiB')
  return made
}

function withRegistry(client: Api) {
  let entry: (() => DirtyEntry) | null = null
  const registry = { register: (next: (() => DirtyEntry) | null) => void (entry = next) }
  const Wrap = ({ children }: { children: ReactNode }) => (
    <SectionDirtyContext.Provider value={registry}>{children}</SectionDirtyContext.Provider>
  )
  render(<AdvancedSection client={client} />, { wrapper: Wrap })
  return () => entry!()
}

describe('the form', () => {
  it('advanced_section_loads_and_saves', async () => {
    const { saveAdvanced } = await open(ADVANCED)
    expect(cacheField().value).toBe('32')
    expect(recheckBox().checked).toBe(false)
    expect(preallocateBox().checked).toBe(true)
    fireEvent.change(cacheField(), { target: { value: '256' } })
    fireEvent.click(recheckBox())
    fireEvent.click(preallocateBox())
    save()
    await waitFor(() => expect(saveAdvanced).toHaveBeenCalledTimes(1))
    expect(saveAdvanced).toHaveBeenCalledWith({ cache_size_mib: 256, recheck_on_completion: true, preallocate: false })
    expect(await screen.findByText('Saved.')).toBeTruthy()
  })

  it('an_untouched_form_saves_what_was_loaded', async () => {
    const { saveAdvanced } = await open({ cache_size_mib: 0, recheck_on_completion: true, preallocate: false })
    expect(cacheField().value).toBe('0')
    save()
    await waitFor(() => expect(saveAdvanced).toHaveBeenCalledTimes(1))
    expect(saveAdvanced).toHaveBeenCalledWith({ cache_size_mib: 0, recheck_on_completion: true, preallocate: false })
  })

  it('a_cache_refusal_is_shown', async () => {
    const { saveAdvanced } = await open(ADVANCED)
    for (const bad of ['16385', '1e3', '-1', '1.5', '', '9'.repeat(400)]) {
      fireEvent.change(cacheField(), { target: { value: bad } })
      save()
      expect((await screen.findByRole('alert')).textContent, bad).toBe(BAD_CACHE)
      // The typed text stays, and nothing goes out.
      expect(cacheField().value).toBe(bad)
    }
    expect(saveAdvanced).not.toHaveBeenCalled()
    // A plain number goes out as that number.
    fireEvent.change(cacheField(), { target: { value: '16384' } })
    save()
    await waitFor(() => expect(saveAdvanced).toHaveBeenCalledTimes(1))
    expect(saveAdvanced.mock.calls[0][0].cache_size_mib).toBe(16384)
  })

  it('a_server_refusal_is_shown_as_it_is', async () => {
    const { saveAdvanced } = await open(ADVANCED)
    saveAdvanced.mockRejectedValueOnce(new ApiError(400, 'invalid_setting', BAD_CACHE))
    fireEvent.change(cacheField(), { target: { value: '64' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe(BAD_CACHE)
    expect(cacheField().value).toBe('64')
  })

  it('a_failed_save_keeps_what_was_typed', async () => {
    const made = make(ADVANCED)
    const entry = withRegistry(made.client)
    await screen.findByLabelText('Disk cache MiB')
    made.saveAdvanced.mockRejectedValueOnce(
      new ApiError(500, 'advanced_not_applied', 'the session has shut down'),
    )
    fireEvent.change(cacheField(), { target: { value: '99' } })
    fireEvent.click(recheckBox())
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('the session has shut down')
    expect(cacheField().value).toBe('99')
    expect(recheckBox().checked).toBe(true)
    expect(screen.queryByText('Saved.')).toBeNull()
    expect(entry().dirty).toBe(true)
  })

  it('a_double_submit_sends_once', async () => {
    const { saveAdvanced } = await open(ADVANCED)
    saveAdvanced.mockImplementation(() => new Promise<ProductSettings>(() => {}))
    fireEvent.change(cacheField(), { target: { value: '64' } })
    const form = cacheField().closest('form') as HTMLFormElement
    fireEvent.submit(form)
    fireEvent.submit(form)
    expect(saveAdvanced).toHaveBeenCalledTimes(1)
  })

  it('an_edit_typed_while_saving_is_kept', async () => {
    const made = make(ADVANCED)
    let answer: (value: ProductSettings) => void = () => {}
    made.saveAdvanced.mockImplementation(
      () => new Promise<ProductSettings>((resolve) => void (answer = resolve)),
    )
    const entry = withRegistry(made.client)
    await screen.findByLabelText('Disk cache MiB')
    fireEvent.change(cacheField(), { target: { value: '64' } })
    save()
    await waitFor(() => expect(made.saveAdvanced).toHaveBeenCalledTimes(1))
    // Typed while the save is out.
    fireEvent.change(cacheField(), { target: { value: '128' } })
    await act(async () => answer({ speed: SPEED, downloads: DOWNLOADS, advanced: { ...ADVANCED, cache_size_mib: 64 } }))
    await waitFor(() => expect(entry().dirty).toBe(true))
    // The form holds an edit the save did not carry: `Saved.` would speak for it.
    expect(screen.queryByText('Saved.')).toBeNull()
    expect(cacheField().value).toBe('128')
    expect(entry().dirty).toBe(true)
    // Typed back to what was saved, nothing is unsaved: the answer is the saved value.
    fireEvent.change(cacheField(), { target: { value: '64' } })
    expect(entry().dirty).toBe(false)
  })

  it('the_section_is_clean_after_a_save', async () => {
    const made = make(ADVANCED)
    const entry = withRegistry(made.client)
    await screen.findByLabelText('Disk cache MiB')
    fireEvent.change(cacheField(), { target: { value: '64' } })
    expect(entry().dirty).toBe(true)
    save()
    await screen.findByText('Saved.')
    expect(entry().dirty).toBe(false)
  })
})

describe('an old server', () => {
  it('an_old_server_shows_too_old', async () => {
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS }),
    } as unknown as Api
    render(<AdvancedSection client={client} />)
    expect(await screen.findByText(/too old to change its settings/)).toBeTruthy()
    expect(screen.queryByLabelText('Disk cache MiB')).toBeNull()
  })

  it('a_404_on_load_shows_too_old', async () => {
    const client = {
      settings: () => Promise.reject(new ApiError(404, null, 'not found')),
    } as unknown as Api
    render(<AdvancedSection client={client} />)
    expect(await screen.findByText(/too old to change its settings/)).toBeTruthy()
  })

  it('a_404_on_save_leaves_nothing_unsaved', async () => {
    const made = make(ADVANCED)
    const entry = withRegistry(made.client)
    await screen.findByLabelText('Disk cache MiB')
    made.saveAdvanced.mockRejectedValueOnce(new ApiError(404, null, 'not found'))
    fireEvent.change(cacheField(), { target: { value: '64' } })
    expect(entry().dirty).toBe(true)
    save()
    await screen.findByText(/too old to change its settings/)
    expect(entry().dirty).toBe(false)
  })
})
