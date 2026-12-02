// @vitest-environment jsdom
/**
 * The gate in front of the player, against a fake client.
 *
 * The question exists for one case - a paused torrent and a file that is not all here - and every
 * other case has to reach the player without a word, so each branch gets its own render and its own
 * count of resumes: a gate that asked everything, or that played everything, would still show a
 * dialog with the right buttons. `Resume and play` is the only branch that speaks to the server, and
 * it speaks once: the double press is sent in one tick, the way a fast double click arrives, because
 * two resumes of one torrent would be two requests for it. The player is the real one, opened on a
 * probe that never answers, so the question "did the player open" is answered by the player's own
 * dialog rather than by a stand-in.
 *
 * @module components/PlayGate.test
 */
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import PlayGate from './PlayGate'
import { ApiError } from '../api/client'
import type { Api } from '../api/client'
import { installDialogShim } from '../dialog-shim'

afterEach(cleanup)
installDialogShim()

const ID = 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678'
const NAME = 'Sintel (2010)/movie.mkv'

/** The question's body, in the words the brief fixes. */
const ASK_COPY =
  'This file has not finished downloading and the torrent is paused, so the player can only show the part that is already here. Resume the download so the rest arrives while it plays?'

/** The player's dialog names itself after the file it plays; the question's heading names the question. */
const playerDialog = (): HTMLElement | null =>
  screen.queryByRole('dialog', { name: /^Play / })

/**
 * A client that records its resumes and answers them however the test asks. The probe never
 * answers: the player stays on its dialog with no engine behind it, which is all these tests need.
 */
function fakeClient(answer: (id: string) => Promise<void> = async () => {}): {
  client: Api
  resume: ReturnType<typeof vi.fn>
} {
  const resume = vi.fn((id: string) => answer(id))
  const client = {
    resume,
    probe: () => new Promise<never>(() => {}),
  } as unknown as Api
  return { client, resume }
}

/** The gate, with the paused-and-unfinished case as the default. */
function gate(
  client: Api,
  over: { paused?: boolean; incomplete?: boolean; onClose?: () => void } = {},
) {
  return (
    <PlayGate
      id={ID}
      file={0}
      name={NAME}
      client={client}
      paused={over.paused ?? true}
      incomplete={over.incomplete ?? true}
      onClose={over.onClose ?? (() => {})}
    />
  )
}

async function flush(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0))
    await new Promise((resolve) => setTimeout(resolve, 0))
  })
}

describe('the question', () => {
  it('a paused torrent with an unfinished file asks before it plays', async () => {
    const { client, resume } = fakeClient()
    render(gate(client))
    await flush()

    expect(screen.getByRole('heading', { name: 'Torrent is paused' })).toBeTruthy()
    for (const label of ['Cancel', 'Play anyway', 'Resume and play']) {
      expect(
        screen.getByRole('button', { name: label }),
        `the question has no ${label} button`,
      ).toBeTruthy()
    }
    const dialog = screen.getByRole('dialog')
    expect(
      (dialog.textContent ?? '').includes(NAME),
      'the question did not name the file it is about',
    ).toBe(true)
    expect(
      (dialog.textContent ?? '').includes(ASK_COPY),
      'the question did not say why it is asking',
    ).toBe(true)
    expect(playerDialog(), 'the player opened without asking').toBeNull()
    expect(resume.mock.calls.length, 'asking the question already resumed the torrent').toBe(0)
  })

  it('Resume and play resumes the torrent once and then opens the player', async () => {
    const { client, resume } = fakeClient()
    render(gate(client))
    await flush()

    // Two presses inside one commit: the second arrives before the first has painted itself as
    // busy, and one torrent should only ever be asked to resume once.
    const button = screen.getByRole('button', { name: 'Resume and play' })
    act(() => {
      fireEvent.click(button)
      fireEvent.click(button)
    })
    await flush()

    expect(resume.mock.calls.length, 'the double press sent more than one resume').toBe(1)
    expect(resume.mock.calls[0]?.[0], 'the resume did not name the torrent').toBe(ID)
    expect(
      screen.queryByRole('heading', { name: 'Torrent is paused' }),
      'the question stayed up after the resume was accepted',
    ).toBeNull()
    expect(playerDialog(), 'the player did not open after the resume was accepted').not.toBeNull()
  })

  it('Play anyway opens the player and sends nothing', async () => {
    const { client, resume } = fakeClient()
    render(gate(client))
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Play anyway' }))
    await flush()

    expect(resume.mock.calls.length, 'Play anyway resumed the torrent').toBe(0)
    expect(playerDialog(), 'Play anyway did not open the player').not.toBeNull()
  })

  it('Cancel and Escape close the question and open no player', async () => {
    // Cancel: the question goes away, nothing is sent, the player stays closed.
    const cancelled = vi.fn()
    const first = fakeClient()
    render(gate(first.client, { onClose: cancelled }))
    await flush()
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    await flush()
    expect(
      cancelled.mock.calls.length === 1 &&
        first.resume.mock.calls.length === 0 &&
        playerDialog() === null,
      'Cancel did not close the question, or it resumed or played something on the way out',
    ).toBe(true)
    cleanup()

    // Escape: the browser's own close request, answered the way Cancel is.
    const escaped = vi.fn()
    const second = fakeClient()
    render(gate(second.client, { onClose: escaped }))
    await flush()
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
    await flush()
    expect(
      escaped.mock.calls.length === 1 &&
        second.resume.mock.calls.length === 0 &&
        playerDialog() === null,
      'Escape did not close the question, or it resumed or played something on the way out',
    ).toBe(true)
  })

  it('a refused resume stays in the question with the reason and opens no player', async () => {
    const { client, resume } = fakeClient(async () => {
      throw new ApiError(409, 'torrent_not_found', 'no torrent with that id')
    })
    render(gate(client))
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Resume and play' }))
    await flush()

    const dialog = screen.getByRole('dialog')
    expect(
      (dialog.textContent ?? '').includes('no torrent with that id'),
      'the refusal was not shown in the question',
    ).toBe(true)
    expect(playerDialog(), 'a refused resume opened the player').toBeNull()
    const again = screen.getByRole('button', { name: 'Resume and play' }) as HTMLButtonElement
    expect(again.disabled, 'the buttons stayed quiet after a refusal').toBe(false)
    expect(resume.mock.calls.length, 'a refused resume was sent twice by itself').toBe(1)
  })

  it('while the resume is on the wire the question cannot be closed', async () => {
    // A resume the test holds open: the question must not be answerable while it is unanswered.
    let release: () => void = () => {}
    const wire = new Promise<void>((resolve) => {
      release = resolve
    })
    const closed = vi.fn()
    const { client } = fakeClient(() => wire)
    render(gate(client, { onClose: closed }))
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Resume and play' }))
    await flush()

    // Every way out goes quiet together: the three buttons, the close X, and Escape, which is the
    // browser's own close request and is refused for the same reason.
    for (const label of ['Cancel', 'Play anyway', 'Resume and play', 'Close']) {
      expect(
        (screen.getByRole('button', { name: label }) as HTMLButtonElement).disabled,
        `${label} stayed live while the resume was on the wire`,
      ).toBe(true)
    }
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
    await flush()
    expect(
      closed.mock.calls.length,
      'Escape closed the question while the resume was on the wire',
    ).toBe(0)
    expect(playerDialog(), 'the player opened before the resume was answered').toBeNull()

    // Answered: the question goes and the player opens.
    await act(async () => {
      release()
    })
    await flush()
    expect(playerDialog(), 'the player did not open once the resume was answered').not.toBeNull()
  })

  it('a torrent that is not paused, or a finished file, plays at once', async () => {
    // Not paused: the question has nothing to ask, even with bytes still missing.
    const running = fakeClient()
    render(gate(running.client, { paused: false, incomplete: true }))
    await flush()
    expect(playerDialog(), 'a running torrent asked before it played').not.toBeNull()
    expect(screen.queryByRole('heading', { name: 'Torrent is paused' })).toBeNull()
    cleanup()

    // Paused, but the file is whole: there is nothing left to wait for.
    const finished = fakeClient()
    render(gate(finished.client, { paused: true, incomplete: false }))
    await flush()
    expect(playerDialog(), 'a finished file asked before it played').not.toBeNull()
    expect(screen.queryByRole('heading', { name: 'Torrent is paused' })).toBeNull()
  })

  it('the question is decided once: a torrent that resumes underneath it keeps the player open', async () => {
    // Answered with Play anyway, and the list refreshes with the torrent running: the player that
    // was opened does not close over a prop that moved on.
    const { client } = fakeClient()
    const { rerender } = render(gate(client))
    await flush()
    fireEvent.click(screen.getByRole('button', { name: 'Play anyway' }))
    await flush()
    rerender(gate(client, { paused: false }))
    await flush()
    expect(
      playerDialog(),
      'the player closed when the torrent resumed underneath it',
    ).not.toBeNull()
    cleanup()

    // Still asking, and the torrent resumes by itself: the question is not withdrawn either.
    const asking = fakeClient()
    const second = render(gate(asking.client))
    await flush()
    second.rerender(gate(asking.client, { paused: false }))
    await flush()
    expect(
      screen.getByRole('heading', { name: 'Torrent is paused' }),
      'the question went away when the torrent resumed underneath it',
    ).toBeTruthy()
    expect(playerDialog(), 'the player opened while the question was still up').toBeNull()
  })
})
