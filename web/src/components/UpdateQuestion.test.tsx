// @vitest-environment jsdom
/**
 * The update question: asked once per server when the settings say nobody answered, its answer
 * saved through `saveUpdates`, and a refused save said in place with the dialog kept open.
 *
 * The fake client answers the shape the server's real route answers (`updates` with `check`,
 * `version` and `available`), and a server from before the feature answers without the key.
 *
 * @module components/UpdateQuestion.test
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { installDialogShim } from '../dialog-shim'
import { ApiError } from '../api/client'
import type { Api, ProductSettings, UpdatesSettings } from '../api/client'
import { UpdateQuestionHost } from './UpdateQuestion'

installDialogShim()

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

/** A settings body of the shape the server's real route answers, the updates section as the test says. */
function body(updates: UpdatesSettings | undefined): ProductSettings {
  return { speed: SPEED, downloads: DOWNLOADS, ...(updates === undefined ? {} : { updates }) }
}

function makeClient(updates: UpdatesSettings | undefined, saveUpdates: ReturnType<typeof vi.fn>): Api {
  return {
    settings: () => Promise.resolve(body(updates)),
    saveUpdates,
  } as unknown as Api
}

const QUESTION = 'Check for updates?'

/** Let the host's settings read land. */
async function flush(): Promise<void> {
  await act(async () => {
    for (let round = 0; round < 10; round += 1) await Promise.resolve()
  })
}

const asked = (): boolean => screen.queryByText(QUESTION) !== null

describe('the question', () => {
  it('asks_when_the_server_never_answered', async () => {
    const client = makeClient({ check: null, version: '0.5.8', available: null }, vi.fn())
    render(<UpdateQuestionHost client={client} />)
    await flush()
    expect(asked(), 'a server that never answered was not asked').toBe(true)
    expect(screen.getByText('Check for updates?')).toBeTruthy()
    // Focus starts on `Not now`, the choice a keyboard or a remote reaches first.
    expect(document.activeElement, 'the focus did not start on Not now').toBe(
      screen.getByRole('button', { name: 'Not now' }),
    )
  })

  it('does_not_ask_when_the_answer_is_false', async () => {
    const client = makeClient({ check: false, version: '0.5.8', available: null }, vi.fn())
    render(<UpdateQuestionHost client={client} />)
    await flush()
    expect(asked(), 'a server answered no was asked again').toBe(false)
  })

  it('does_not_ask_when_the_answer_is_true', async () => {
    const client = makeClient({ check: true, version: '0.5.8', available: null }, vi.fn())
    render(<UpdateQuestionHost client={client} />)
    await flush()
    expect(asked(), 'a server answered yes was asked again').toBe(false)
  })

  it('does_not_ask_an_older_server', async () => {
    // An answer without the `updates` key is a server from before the feature.
    const client = makeClient(undefined, vi.fn())
    render(<UpdateQuestionHost client={client} />)
    await flush()
    expect(asked(), 'a server without the updates section was asked').toBe(false)
  })

  it('check_automatically_saves_true', async () => {
    const saveUpdates = vi.fn(() =>
      Promise.resolve(body({ check: true, version: '0.5.8', available: null })),
    )
    const client = makeClient({ check: null, version: '0.5.8', available: null }, saveUpdates)
    render(<UpdateQuestionHost client={client} />)
    await flush()
    fireEvent.click(screen.getByRole('button', { name: 'Check automatically' }))
    await waitFor(() => expect(saveUpdates).toHaveBeenCalledTimes(1))
    expect(saveUpdates, 'the answer was not saved as true').toHaveBeenCalledWith(true)
    await waitFor(() => expect(asked(), 'the question stayed after the answer').toBe(false))
  })

  it('not_now_saves_false', async () => {
    const saveUpdates = vi.fn(() =>
      Promise.resolve(body({ check: false, version: '0.5.8', available: null })),
    )
    const client = makeClient({ check: null, version: '0.5.8', available: null }, saveUpdates)
    render(<UpdateQuestionHost client={client} />)
    await flush()
    fireEvent.click(screen.getByRole('button', { name: 'Not now' }))
    await waitFor(() => expect(saveUpdates).toHaveBeenCalledTimes(1))
    expect(saveUpdates, 'the answer was not saved as false').toHaveBeenCalledWith(false)
    await waitFor(() => expect(asked()).toBe(false))
  })

  it('escape_saves_false', async () => {
    const saveUpdates = vi.fn(() =>
      Promise.resolve(body({ check: false, version: '0.5.8', available: null })),
    )
    const client = makeClient({ check: null, version: '0.5.8', available: null }, saveUpdates)
    render(<UpdateQuestionHost client={client} />)
    await flush()
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
    await waitFor(() => expect(saveUpdates).toHaveBeenCalledTimes(1))
    expect(saveUpdates, 'Escape did not save Not now').toHaveBeenCalledWith(false)
    await waitFor(() => expect(asked()).toBe(false))
  })

  it('arrows_move_between_the_two_buttons', async () => {
    // A TV remote's arrows move between the two choices, the way the detail tabs and the menus
    // answer them; an arrow on the close X belongs to that button, not the dialog.
    const client = makeClient({ check: null, version: '0.5.8', available: null }, vi.fn())
    render(<UpdateQuestionHost client={client} />)
    await flush()
    const notNow = screen.getByRole('button', { name: 'Not now' })
    const check = screen.getByRole('button', { name: 'Check automatically' })
    notNow.focus()
    fireEvent.keyDown(notNow, { key: 'ArrowRight' })
    expect(document.activeElement, 'ArrowRight did not move to Check automatically').toBe(check)
    fireEvent.keyDown(check, { key: 'ArrowLeft' })
    expect(document.activeElement, 'ArrowLeft did not move back to Not now').toBe(notNow)
    const close = screen.getByRole('button', { name: 'Close' })
    close.focus()
    fireEvent.keyDown(close, { key: 'ArrowRight' })
    expect(document.activeElement, 'an arrow on the close X moved the focus').toBe(close)
  })

  it('a_failed_save_says_why_and_stays_open', async () => {
    let reject: (cause: unknown) => void = () => {}
    const saveUpdates = vi.fn(
      () =>
        new Promise<ProductSettings>((_resolve, r) => {
          reject = r
        }),
    )
    const client = makeClient({ check: null, version: '0.5.8', available: null }, saveUpdates)
    render(<UpdateQuestionHost client={client} />)
    await flush()
    fireEvent.click(screen.getByRole('button', { name: 'Check automatically' }))
    await waitFor(() => expect(saveUpdates).toHaveBeenCalledTimes(1))
    // While the save is on the wire the buttons are disabled: a second press cannot start a second save.
    expect(
      screen.getByRole<HTMLButtonElement>('button', { name: 'Check automatically' }).disabled,
      'the button was live while the save was on the wire',
    ).toBe(true)
    expect(
      screen.getByRole<HTMLButtonElement>('button', { name: 'Not now' }).disabled,
      'the other button was live while the save was on the wire',
    ).toBe(true)
    await act(async () => {
      reject(new ApiError(500, null, 'the server refused'))
    })
    expect(await screen.findByText('the server refused'), 'the refusal was not shown').toBeTruthy()
    expect(asked(), 'the failed save closed the question').toBe(true)
    // A second Escape walks away without saving: the question comes back on the next load.
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
    await waitFor(() => expect(asked()).toBe(false))
    expect(saveUpdates, 'the walk away saved').toHaveBeenCalledTimes(1)
  })
})