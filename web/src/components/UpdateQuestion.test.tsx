// @vitest-environment jsdom
/**
 * The update question: asked once per server when the settings say nobody answered, its answer
 * saved through `saveUpdates`, and a refused save said in place with the dialog kept open. The
 * question waits while another dialog is open, the player is in full screen or Settings covers the
 * page, and it stays once it has opened; the host's watch over the screen stops with the opening.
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

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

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

/** A stand-in for one of the page's own dialogs: open in the document, so the host's watch sees it. */
function otherDialog(): HTMLDialogElement {
  const dialog = document.createElement('dialog')
  dialog.setAttribute('open', '')
  document.body.append(dialog)
  return dialog
}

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
    // The walk away works through either dismissal - a second Escape or the close X - and saves
    // nothing: the question comes back on the next load.
    for (const dismiss of ['Escape', 'Close'] as const) {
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
      // The second dismissal walks away without saving.
      if (dismiss === 'Escape') fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
      else fireEvent.click(screen.getByRole('button', { name: 'Close' }))
      await waitFor(() => expect(asked()).toBe(false))
      expect(saveUpdates, `the ${dismiss} walk away saved`).toHaveBeenCalledTimes(1)
      cleanup()
    }
  })

  it('waits_while_another_dialog_is_open', async () => {
    // The question waits while a dialog of the page's own is open, and opens the moment it is gone.
    const other = otherDialog()
    const client = makeClient({ check: null, version: '0.5.8', available: null }, vi.fn())
    render(<UpdateQuestionHost client={client} />)
    await flush()
    expect(asked(), 'the question opened over another dialog').toBe(false)
    other.remove()
    expect(await screen.findByText(QUESTION), 'the question never opened after the other dialog went').toBeTruthy()
  })

  it('waits_while_full_screen', async () => {
    // The player in full screen holds the screen: the question waits, and opens when it leaves.
    const frame = document.createElement('div')
    Object.defineProperty(document, 'fullscreenElement', { value: frame, configurable: true })
    const client = makeClient({ check: null, version: '0.5.8', available: null }, vi.fn())
    render(<UpdateQuestionHost client={client} />)
    await flush()
    expect(asked(), 'the question opened in full screen').toBe(false)
    Object.defineProperty(document, 'fullscreenElement', { value: null, configurable: true })
    act(() => {
      document.dispatchEvent(new Event('fullscreenchange'))
    })
    expect(await screen.findByText(QUESTION), 'the question never opened after full screen ended').toBeTruthy()
  })

  it('waits_while_hidden', async () => {
    // Settings covers the page: the question waits for the screen back, and opens when it comes.
    const client = makeClient({ check: null, version: '0.5.8', available: null }, vi.fn())
    const { rerender } = render(<UpdateQuestionHost client={client} hidden />)
    await flush()
    expect(asked(), 'the question opened under Settings').toBe(false)
    rerender(<UpdateQuestionHost client={client} hidden={false} />)
    expect(await screen.findByText(QUESTION), 'the question never opened when Settings went').toBeTruthy()
  })

  it('stays_when_a_dialog_opens_later', async () => {
    // Once open the question stays: a dialog that opens later does not unmount it, so that dialog's
    // opener is still in the document when it closes.
    const client = makeClient({ check: null, version: '0.5.8', available: null }, vi.fn())
    render(<UpdateQuestionHost client={client} />)
    await flush()
    expect(await screen.findByText(QUESTION), 'the question never opened').toBeTruthy()
    const other = otherDialog()
    await flush()
    expect(asked(), 'the question left when another dialog opened').toBe(true)
    other.remove()
    expect(asked(), 'the question left with the dialog that opened later').toBe(true)
  })

  it('the_observer_stops_once_the_question_opens', async () => {
    // The watch over the screen runs only while there is a question still to show: once the
    // question has opened, the observer that watched for it is disconnected. The spies count
    // every observer in the page, so the assertion names the host's own: the one that watched
    // the document, and the only one that must be gone by the time the question is up.
    const observeSpy = vi.spyOn(MutationObserver.prototype, 'observe')
    const disconnectSpy = vi.spyOn(MutationObserver.prototype, 'disconnect')
    const other = otherDialog()
    const client = makeClient({ check: null, version: '0.5.8', available: null }, vi.fn())
    render(<UpdateQuestionHost client={client} />)
    await flush()
    expect(asked(), 'the question opened over another dialog').toBe(false)
    other.remove()
    expect(await screen.findByText(QUESTION), 'the question never opened after the other dialog went').toBeTruthy()
    const watched = observeSpy.mock.calls.findIndex((call) => call[0] === document.documentElement)
    expect(watched, 'the host never watched the document').toBeGreaterThanOrEqual(0)
    // The host's cleanup is a passive effect: it lands after the commit that shows the question,
    // so the wait is for it, not a read at the first moment the question is up.
    await waitFor(() =>
      expect(disconnectSpy.mock.instances, 'the observer outlived the question').toContain(
        observeSpy.mock.instances[watched],
      ),
    )
  })
})