// @vitest-environment jsdom
/**
 * From "play this torrent" to the player, against a fake client.
 *
 * The row's Play button knows the torrent's id and nothing else, so this component asks for the
 * file list once, fresh, and decides: one playable file plays at once, several ask which one, none
 * says so and closes. The numbers have to be fresh rather than the ones the hook remembered, because
 * `downloaded` is what decides whether the gate asks before playing an unfinished file, and that is
 * a fact about this moment. Every branch ends in `PlayGate` - never in `Player` directly - so the
 * paused-torrent question is the same question the Files tab asks.
 *
 * The player is the real one, opened on a probe that never answers, so "the player opened" is
 * answered by the player's own dialog and the file it plays is the name that dialog carries.
 *
 * @module components/PlayTorrent.test
 */
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import PlayTorrent from './PlayTorrent'
import { ApiError } from '../api/client'
import type { Api, FileInfo } from '../api/client'
import { installDialogShim } from '../dialog-shim'

afterEach(cleanup)
installDialogShim()

const ID = 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678'

/** One file of a torrent, whole unless the case says otherwise. */
function file(index: number, path: string, over: Partial<FileInfo> = {}): FileInfo {
  return {
    index,
    path,
    len: 1_000,
    downloaded: 1_000,
    pad: false,
    priority: 'normal',
    ...over,
  }
}

/**
 * A client whose file list the test decides, and whose probe never answers: the player stays on
 * its own dialog with no engine behind it, which is all these tests need.
 */
function fakeClient(answer: FileInfo[] | (() => Promise<FileInfo[]>)): {
  client: Api
  files: ReturnType<typeof vi.fn>
  probe: ReturnType<typeof vi.fn>
} {
  const files = vi.fn(typeof answer === 'function' ? answer : async () => answer)
  const probe = vi.fn(() => new Promise<never>(() => {}))
  const client = {
    files,
    probe,
  } as unknown as Api
  return { client, files, probe }
}

/** The player's dialog names itself after the file it plays. */
const playerDialog = (): HTMLElement | null => screen.queryByRole('dialog', { name: /^Play / })

/** The chooser's heading is the one thing a player dialog never has. */
const chooser = (): HTMLElement | null =>
  screen.queryByRole('heading', { name: 'Choose a file to play' })

function play(
  client: Api,
  over: { paused?: boolean; onClose?: () => void; onError?: (why: string) => void } = {},
) {
  return (
    <PlayTorrent
      id={ID}
      name="Sintel (2010)"
      client={client}
      paused={over.paused ?? false}
      onClose={over.onClose ?? (() => {})}
      onError={over.onError ?? (() => {})}
    />
  )
}

async function flush(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0))
    await new Promise((resolve) => setTimeout(resolve, 0))
  })
}

describe('playing a torrent', () => {
  it('one playable file goes straight to the player', async () => {
    const { client, files } = fakeClient([file(3, 'movie.mkv')])
    render(play(client))
    await flush()

    expect(files.mock.calls.length, 'the file list was not read exactly once').toBe(1)
    expect(
      playerDialog()?.getAttribute('aria-label'),
      'the player did not open on the one file there is',
    ).toBe('Play movie.mkv')
    expect(chooser(), 'a single playable file still asked which one').toBeNull()
  })

  it('several playable files ask which one, in file order, and the chosen one plays', async () => {
    // A non-video first, so a chosen file's index is not its position in the playable list: the
    // player must be opened on the index, not on where the choice sits.
    const { client, probe } = fakeClient([
      file(0, 'notes.txt'),
      file(1, 'first.mkv'),
      file(2, 'second.mp4'),
      file(3, 'pad.mkv', { pad: true }),
      file(4, 'third.webm'),
    ])
    render(play(client))
    await flush()

    expect(chooser(), 'several playable files did not ask which one').not.toBeNull()
    expect(playerDialog(), 'the player opened before the choice was made').toBeNull()

    // File order, and only the files the player can open: the pad and the text file are absent.
    const choices = screen.getAllByRole('button', { name: /^Play / })
    expect(
      choices.map((choice) => choice.getAttribute('aria-label')),
      'the chooser does not list the playable files in file order',
    ).toEqual(['Play first.mkv', 'Play second.mp4', 'Play third.webm'])

    fireEvent.click(screen.getByRole('button', { name: 'Play second.mp4' }))
    await flush()

    expect(chooser(), 'the chooser stayed up after a file was chosen').toBeNull()
    expect(
      playerDialog()?.getAttribute('aria-label'),
      'the player did not open on the file that was chosen',
    ).toBe('Play second.mp4')
    expect(
      probe.mock.calls,
      'the player was opened on the choice\'s position rather than on the file\'s index',
    ).toContainEqual([ID, 2])
  })

  it('a paused torrent and an unfinished choice ask before playing', async () => {
    const { client } = fakeClient([
      file(0, 'first.mkv'),
      file(1, 'second.mp4', { downloaded: 100, len: 1_000 }),
    ])
    render(play(client, { paused: true }))
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Play second.mp4' }))
    await flush()

    expect(
      screen.getByRole('heading', { name: 'Torrent is paused' }),
      'a paused torrent with an unfinished file played without asking',
    ).toBeTruthy()
    expect(playerDialog(), 'the player opened behind the question').toBeNull()
  })

  it('a paused torrent and a finished choice play at once', async () => {
    const { client } = fakeClient([file(0, 'first.mkv'), file(1, 'second.mp4')])
    render(play(client, { paused: true }))
    await flush()

    // The chosen file is whole (`downloaded === len`), so a paused torrent has nothing to ask.
    fireEvent.click(screen.getByRole('button', { name: 'Play second.mp4' }))
    await flush()

    expect(
      playerDialog(),
      'a paused torrent with a whole file still asked before playing it',
    ).not.toBeNull()
    expect(
      screen.queryByRole('heading', { name: 'Torrent is paused' }),
      'a paused torrent with a whole file showed the question anyway',
    ).toBeNull()
  })

  it('no playable file says so and closes', async () => {
    const onError = vi.fn()
    const onClose = vi.fn()
    const { client } = fakeClient([file(0, 'notes.txt'), file(1, 'readme.nfo')])
    render(play(client, { onError, onClose }))
    await flush()

    expect(
      onError.mock.calls,
      'a torrent with nothing to play did not say so in the words the screen shows',
    ).toEqual([['This torrent has no file the player can open.']])
    expect(onClose.mock.calls.length, 'the torrent was left in a state it cannot play').toBe(1)
    expect(
      onError.mock.invocationCallOrder[0]! < onClose.mock.invocationCallOrder[0]!,
      'the reason was reported after the thing it explains went away',
    ).toBe(true)
    expect(playerDialog(), 'a torrent with nothing to play opened the player').toBeNull()
  })

  it('a refused file list reports the reason and closes', async () => {
    const onError = vi.fn()
    const onClose = vi.fn()
    const { client } = fakeClient(() =>
      Promise.reject(new ApiError(409, 'no_metadata', 'no metadata for that torrent')),
    )
    render(play(client, { onError, onClose }))
    await flush()

    expect(
      onError.mock.calls,
      'a refused file list was not reported in the server\'s own words',
    ).toEqual([['no metadata for that torrent']])
    expect(onClose.mock.calls.length, 'a refused file list left the play state open').toBe(1)
    expect(playerDialog(), 'a refused file list opened the player').toBeNull()
  })

  it('Cancel and Escape close the chooser and play nothing', async () => {
    // Cancel.
    const cancelled = vi.fn()
    const first = fakeClient([file(0, 'first.mkv'), file(1, 'second.mp4')])
    render(play(first.client, { onClose: cancelled }))
    await flush()
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    await flush()
    expect(
      cancelled.mock.calls.length === 1 && playerDialog() === null,
      'Cancel did not ask to close the chooser, or it played something on the way out',
    ).toBe(true)
    cleanup()

    // Escape: the browser's own close request, answered the way Cancel is.
    const escaped = vi.fn()
    const second = fakeClient([file(0, 'first.mkv'), file(1, 'second.mp4')])
    render(play(second.client, { onClose: escaped }))
    await flush()
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
    await flush()
    expect(
      escaped.mock.calls.length === 1 && playerDialog() === null,
      'Escape did not ask to close the chooser, or it played something on the way out',
    ).toBe(true)
  })

  it('the chooser starts on the first file, not on Cancel', async () => {
    const { client } = fakeClient([file(0, 'first.mkv'), file(1, 'second.mp4')])
    render(play(client))
    await flush()

    expect(
      document.activeElement,
      'the keyboard starts on Cancel instead of on the first file',
    ).toBe(screen.getByRole('button', { name: 'Play first.mkv' }))
  })

  it('while the file list is on the wire the page is held and Cancel gives up', async () => {
    vi.useFakeTimers()
    let answer: (files: FileInfo[]) => void = () => {}
    const { client, probe } = fakeClient(
      () =>
        new Promise<FileInfo[]>((resolve) => {
          answer = resolve
        }),
    )
    const onClose = vi.fn()
    const onError = vi.fn()
    render(play(client, { onClose, onError }))

    // At once: a modal dialog named for what is happening, holding the page behind it, with
    // nothing drawn yet so a fast server shows no flash.
    const holding = screen.getByRole('dialog', { name: 'Opening the player' })
    expect(
      holding.className.includes('opacity-0'),
      'the holding dialog showed a flash before the server had a chance to answer',
    ).toBe(true)
    expect(screen.queryByText('Reading the file list')).toBeNull()

    // After 400 ms the dialog says what it is waiting for.
    act(() => {
      vi.advanceTimersByTime(400)
    })
    await act(async () => {
      await Promise.resolve()
    })
    expect(screen.getByText('Reading the file list'), 'a slow read said nothing').toBeTruthy()
    expect(
      holding.className.includes('opacity-0'),
      'the holding dialog stayed invisible after the read became slow',
    ).toBe(false)
    expect(
      holding.getAttribute('aria-busy'),
      'the holding dialog did not say it was busy',
    ).toBe('true')
    // The focus was on the page (the dialog itself or `body`) while it waited, so the control that
    // appeared takes it rather than leaving the keyboard behind an inert page.
    expect(
      document.activeElement,
      'Cancel did not take the focus once it appeared',
    ).toBe(screen.getByRole('button', { name: 'Cancel' }))

    // Cancel gives up: the late answer opens nothing and calls nothing more.
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(onClose, 'Cancel did not give up the read').toHaveBeenCalledTimes(1)

    await act(async () => {
      answer([file(0, 'first.mkv'), file(1, 'second.mp4')])
      await Promise.resolve()
    })
    await act(async () => {
      await Promise.resolve()
    })

    expect(chooser(), 'a cancelled read still offered the files').toBeNull()
    expect(playerDialog(), 'a cancelled read still opened the player').toBeNull()
    expect(onClose, 'a cancelled read called back again').toHaveBeenCalledTimes(1)
    expect(probe, 'a cancelled read opened the player').not.toHaveBeenCalled()
    vi.useRealTimers()
  })

  it('an answer that cannot be read reports it and closes', async () => {
    // An array whose first element cannot be read: the reading throws even after `playableFiles`
    // has its own guard. The pending dialog must end, not stay up over nothing.
    const unreadable = [file(0, 'movie.mkv')]
    Object.defineProperty(unreadable, 0, {
      get() {
        throw new ApiError(500, 'bad_answer', 'the file list could not be read')
      },
    })
    const onError = vi.fn()
    const onClose = vi.fn()
    const { client } = fakeClient(async () => unreadable)
    render(play(client, { onError, onClose }))
    await flush()

    expect(onError.mock.calls, 'an unreadable answer did not say why').toEqual([
      ['the file list could not be read'],
    ])
    expect(onClose.mock.calls.length, 'an unreadable answer left the dialog up').toBe(1)
    expect(chooser(), 'an unreadable answer opened the chooser').toBeNull()
    expect(playerDialog(), 'an unreadable answer opened the player').toBeNull()
  })

  it('a request that lands after unmount calls back nothing', async () => {
    let answer: (files: FileInfo[]) => void = () => {}
    const { client } = fakeClient(
      () =>
        new Promise<FileInfo[]>((resolve) => {
          answer = resolve
        }),
    )
    const onError = vi.fn()
    const onClose = vi.fn()
    const { unmount } = render(play(client, { onError, onClose }))
    unmount()

    await act(async () => {
      answer([file(0, 'notes.txt')])
      await Promise.resolve()
    })
    expect(
      onError.mock.calls.length + onClose.mock.calls.length,
      'a file list that arrived after unmount still spoke',
    ).toBe(0)
  })
})
