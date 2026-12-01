// @vitest-environment jsdom
/**
 * The Seeding section of Settings: the two limits and the action taken when one is reached.
 *
 * @module components/settings/SeedingSection.test
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import SeedingSection from './SeedingSection'
import { SectionDirtyContext } from './useSectionDirty'
import type { DirtyEntry } from './useSectionDirty'
import type { ReactNode } from 'react'
import { ApiError } from '../../api/client'
import type { Api, ProductSettings, SeedingSettings } from '../../api/client'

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

const SEEDING: SeedingSettings = { ratio: 1.5, minutes: 60, action: 'pause' }

function make(seeding: SeedingSettings) {
  const saveSeeding = vi.fn((change: SeedingSettings): Promise<ProductSettings> =>
    Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, seeding: change }),
  )
  const client = {
    settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, seeding }),
    saveSeeding,
  } as unknown as Api
  return { client, saveSeeding }
}

const ratioField = () => screen.getByLabelText('Stop seeding at ratio') as HTMLInputElement
const minutesField = () => screen.getByLabelText('Stop seeding after minutes') as HTMLInputElement
const actionSelect = () => screen.getByLabelText('When a limit is reached') as HTMLSelectElement
const save = () => fireEvent.click(screen.getByRole('button', { name: 'Save' }))

async function open(seeding: SeedingSettings) {
  const made = make(seeding)
  render(<SeedingSection client={made.client} />)
  await screen.findByLabelText('Stop seeding at ratio')
  return made
}

describe('the form', () => {
  it('seeding_section_loads_saves_and_shows_saved', async () => {
    const { saveSeeding } = await open(SEEDING)
    expect(ratioField().value).toBe('1.5')
    expect(minutesField().value).toBe('60')
    expect(actionSelect().value).toBe('pause')
    fireEvent.change(ratioField(), { target: { value: '2' } })
    save()
    await waitFor(() => expect(saveSeeding).toHaveBeenCalled())
    expect(saveSeeding).toHaveBeenCalledWith({ ratio: 2, minutes: 60, action: 'pause' })
    expect(await screen.findByText('Saved.')).toBeTruthy()
  })

  it('the_action_is_sent_with_the_limits', async () => {
    const { saveSeeding } = await open(SEEDING)
    fireEvent.change(actionSelect(), { target: { value: 'remove' } })
    save()
    await waitFor(() => expect(saveSeeding).toHaveBeenCalled())
    expect(saveSeeding).toHaveBeenCalledWith({ ratio: 1.5, minutes: 60, action: 'remove' })
  })

  it('an_empty_field_saves_as_no_limit', async () => {
    const { saveSeeding } = await open(SEEDING)
    fireEvent.change(ratioField(), { target: { value: '' } })
    fireEvent.change(minutesField(), { target: { value: '' } })
    save()
    await waitFor(() => expect(saveSeeding).toHaveBeenCalled())
    expect(saveSeeding).toHaveBeenCalledWith({ ratio: null, minutes: null, action: 'pause' })
  })

  it('a_bad_ratio_shows_the_refusal', async () => {
    const { saveSeeding } = await open(SEEDING)
    fireEvent.change(ratioField(), { target: { value: '1,5' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('The ratio must be a number from 0 to 9999.')
    expect(saveSeeding).not.toHaveBeenCalled()
    // Minutes are checked the same way, with their own words.
    fireEvent.change(ratioField(), { target: { value: '2' } })
    fireEvent.change(minutesField(), { target: { value: '0' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('The seeding time must be from 1 to 525600 minutes.')
    expect(saveSeeding).not.toHaveBeenCalled()
    // A refused field is not sent, and the typed text is kept.
    expect(ratioField().value).toBe('2')
    expect(minutesField().value).toBe('0')
  })

  it('a_server_refusal_is_shown', async () => {
    const { saveSeeding } = await open(SEEDING)
    saveSeeding.mockRejectedValueOnce(
      new ApiError(400, 'invalid_setting', 'The ratio is too high for this server.'),
    )
    fireEvent.change(minutesField(), { target: { value: '120' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('The ratio is too high for this server.')
    expect(minutesField().value).toBe('120')
  })

  it('a_server_refusal_is_shown_for_a_value_the_form_accepts', async () => {
    const { saveSeeding } = await open(SEEDING)
    saveSeeding.mockRejectedValueOnce(
      new ApiError(400, 'invalid_setting', 'The ratio must be a number from 0 to 9999.'),
    )
    fireEvent.change(ratioField(), { target: { value: '9999' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('The ratio must be a number from 0 to 9999.')
    expect(ratioField().value).toBe('9999')
  })

  it('a_missing_action_in_the_answer_falls_back_to_pause', async () => {
    const made = make(SEEDING)
    ;(made.client as { settings: () => Promise<unknown> }).settings = () =>
      Promise.resolve({
        speed: SPEED,
        downloads: DOWNLOADS,
        seeding: { ratio: 2, minutes: null, action: 'bogus' },
      })
    render(<SeedingSection client={made.client} />)
    await screen.findByLabelText('Stop seeding at ratio')
    expect(actionSelect().value).toBe('pause')
  })
})

describe('an old server', () => {
  it('an_old_server_shows_too_old', async () => {
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS }),
    } as unknown as Api
    render(<SeedingSection client={client} />)
    expect(await screen.findByText(/too old to change its settings/)).toBeTruthy()
  })

  it('a_404_on_load_shows_too_old', async () => {
    const client = {
      settings: () => Promise.reject(new ApiError(404, null, 'not found')),
    } as unknown as Api
    render(<SeedingSection client={client} />)
    expect(await screen.findByText(/too old to change its settings/)).toBeTruthy()
  })

  it('a_404_on_save_shows_too_old', async () => {
    const { saveSeeding } = await open(SEEDING)
    saveSeeding.mockRejectedValueOnce(new ApiError(404, null, 'not found'))
    fireEvent.change(minutesField(), { target: { value: '120' } })
    save()
    expect(await screen.findByText(/too old to change its settings/)).toBeTruthy()
  })

  it('a_404_on_save_leaves_nothing_unsaved', async () => {
    const made = make(SEEDING)
    let entry: (() => DirtyEntry) | null = null
    const registry = { register: (next: (() => DirtyEntry) | null) => void (entry = next) }
    const Wrap = ({ children }: { children: ReactNode }) => (
      <SectionDirtyContext.Provider value={registry}>{children}</SectionDirtyContext.Provider>
    )
    render(<SeedingSection client={made.client} />, { wrapper: Wrap })
    await screen.findByLabelText('Stop seeding at ratio')
    made.saveSeeding.mockRejectedValueOnce(new ApiError(404, null, 'not found'))
    fireEvent.change(minutesField(), { target: { value: '120' } })
    expect(entry!().dirty).toBe(true)
    save()
    await screen.findByText(/too old to change its settings/)
    expect(entry!().dirty).toBe(false)
  })

  it('an_edit_typed_while_saving_is_kept', async () => {
    const made = make(SEEDING)
    let answer: (value: ProductSettings) => void = () => {}
    made.saveSeeding.mockImplementationOnce(() => new Promise<ProductSettings>((resolve) => void (answer = resolve)))
    let entry: (() => DirtyEntry) | null = null
    const registry = { register: (next: (() => DirtyEntry) | null) => void (entry = next) }
    const Wrap = ({ children }: { children: ReactNode }) => (
      <SectionDirtyContext.Provider value={registry}>{children}</SectionDirtyContext.Provider>
    )
    render(<SeedingSection client={made.client} />, { wrapper: Wrap })
    await screen.findByLabelText('Stop seeding at ratio')
    fireEvent.change(ratioField(), { target: { value: '2' } })
    save()
    await waitFor(() => expect(made.saveSeeding).toHaveBeenCalledTimes(1))
    // Typed while the save is out.
    fireEvent.change(minutesField(), { target: { value: '90' } })
    await act(async () => answer({ speed: SPEED, downloads: DOWNLOADS, seeding: { ...SEEDING, ratio: 2 } }))
    expect(minutesField().value).toBe('90')
    expect(ratioField().value).toBe('2')
    expect(entry!().dirty).toBe(true)
    expect(screen.queryByText('Saved.')).toBeNull()
    // Typed back to what was saved, nothing is unsaved: the answer is what is saved now.
    fireEvent.change(minutesField(), { target: { value: '60' } })
    expect(entry!().dirty).toBe(false)
  })

  it('a_double_submit_sends_once', async () => {
    const { saveSeeding } = await open(SEEDING)
    saveSeeding.mockImplementation(() => new Promise<ProductSettings>(() => {}))
    fireEvent.change(ratioField(), { target: { value: '2' } })
    const form = ratioField().closest('form') as HTMLFormElement
    fireEvent.submit(form)
    fireEvent.submit(form)
    expect(saveSeeding).toHaveBeenCalledTimes(1)
  })

  it('an_untouched_form_saves_what_was_loaded', async () => {
    const { saveSeeding } = await open(SEEDING)
    save()
    await waitFor(() => expect(saveSeeding).toHaveBeenCalledTimes(1))
    expect(saveSeeding).toHaveBeenCalledWith({ ratio: 1.5, minutes: 60, action: 'pause' })
  })

  it('a_failed_save_keeps_what_was_typed', async () => {
    const { saveSeeding } = await open(SEEDING)
    saveSeeding.mockRejectedValueOnce(new ApiError(500, 'internal', 'The server could not save.'))
    fireEvent.change(ratioField(), { target: { value: '3' } })
    fireEvent.change(minutesField(), { target: { value: '99' } })
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('The server could not save.')
    expect(ratioField().value).toBe('3')
    expect(minutesField().value).toBe('99')
  })
})
