// @vitest-environment jsdom
/**
 * Which torrents have something to play, against a fake client whose file lists the test owns.
 *
 * The list the server gives the table carries no file names, so "this torrent has a video" is a
 * question per torrent, answered by `client.files` and remembered as one boolean. What is worth
 * testing is everything a naive version of that gets wrong: asking a torrent that has no metadata
 * yet (the answer would be a refusal, not a file list), asking it again on every second's refresh,
 * asking a hundred torrents at once, losing the answer for a torrent that came back, and asking
 * anything at all while the screen is not shown. The clock is the test's own (fake timers), so
 * "thirty seconds" is a number the test advances rather than a wait.
 *
 * @module usePlayableTorrents.test
 */
import { act, cleanup, renderHook } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { usePlayableTorrents } from './usePlayableTorrents'
import type { Api, FileInfo } from './api/client'
import type { TorrentRow } from './live'

afterEach(cleanup)
afterEach(() => {
  vi.useRealTimers()
})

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

/** One row of the table, with the metadata already in place unless the case says otherwise. */
function row(id: string, over: Partial<TorrentRow> = {}): TorrentRow {
  return {
    id,
    name: `torrent ${id}`,
    progress: 1,
    download_rate: 0,
    upload_rate: 0,
    num_peers: 0,
    num_seeds: 0,
    state: 'seeding',
    active_time: 0,
    auto_managed: true,
    has_metadata: true,
    is_seed: true,
    layers_missing: 0,
    need_save_resume: false,
    num_web_seeds: 0,
    queue_position: 0,
    save_path: '/downloads',
    seeding_time: 0,
    total_downloaded: 0,
    total_uploaded: 0,
    total_wanted: 1_000,
    total_wasted: 0,
    wanted_done: 1_000,
    rowState: 'seeding',
    ...over,
  }
}

/** A client whose `files` the test decides, counting every call by the id it was given. */
function fakeFiles(answer: (id: string) => Promise<FileInfo[]>): {
  client: Api
  files: ReturnType<typeof vi.fn>
} {
  const files = vi.fn(answer)
  return { client: { files } as unknown as Api, files }
}

const MOVIE = [file(0, 'movie.mkv')]
const NOTES = [file(0, 'notes.txt')]

/** Let every promise the hook just started settle before looking at what it decided. */
async function flush(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0))
  })
}

/** The same on timers the test is holding: only the real microtasks are let through. */
async function drain(): Promise<void> {
  await act(async () => {
    for (let round = 0; round < 20; round += 1) await Promise.resolve()
  })
}

const asked = (files: ReturnType<typeof vi.fn>): string[] =>
  files.mock.calls.map((call) => call[0] as string)

describe('which torrents have something to play', () => {
  it('a torrent with a playable file is in the set; one without is not', async () => {
    const { client } = fakeFiles(async (id) => (id === 'a' ? MOVIE : NOTES))
    const { result, rerender } = renderHook(
      ({ rows }: { rows: TorrentRow[] }) => usePlayableTorrents(client, rows, true),
      { initialProps: { rows: [row('a'), row('b')] } },
    )
    await flush()

    expect([...result.current], 'the torrent with the video is not the one in the set').toEqual(['a'])

    // The table re-renders with a fresh array every second; a set whose contents did not change
    // must keep its identity, or every row is redrawn once a second for nothing.
    const first = result.current
    rerender({ rows: [row('a'), row('b')] })
    await flush()
    expect(result.current === first, 'the set was rebuilt although its contents did not change').toBe(
      true,
    )
  })

  it('a torrent is asked once, and only after it has its metadata', async () => {
    const { client, files } = fakeFiles(async () => MOVIE)
    const { rerender } = renderHook(
      ({ rows }: { rows: TorrentRow[] }) => usePlayableTorrents(client, rows, true),
      { initialProps: { rows: [row('a'), row('b', { has_metadata: false })] } },
    )
    await flush()

    expect(asked(files), 'a torrent without metadata was asked about its files').toEqual(['a'])

    // Three more seconds of the live loop, each with new row objects for the same ids.
    for (let second = 0; second < 3; second += 1) {
      rerender({ rows: [row('a'), row('b', { has_metadata: false })] })
      await flush()
    }
    expect(asked(files), 'a torrent was asked about its files more than once').toEqual(['a'])

    // The metadata arrives: now there is a file list to ask for.
    rerender({ rows: [row('a'), row('b', { has_metadata: true })] })
    await flush()
    expect(asked(files), 'a torrent that just got its metadata was never asked').toEqual(['a', 'b'])
  })

  it('no more than two requests are in flight', async () => {
    // Five torrents, none of which answers until the test says so: a hook that fires them all
    // would be five requests for five file lists at once.
    const pending: { id: string; resolve: (files: FileInfo[]) => void }[] = []
    const files = vi.fn(
      (id: string) =>
        new Promise<FileInfo[]>((resolve) => {
          pending.push({ id, resolve })
        }),
    )
    const client = { files } as unknown as Api
    const rows = ['a', 'b', 'c', 'd', 'e'].map((id) => row(id))

    renderHook(() => usePlayableTorrents(client, rows, true))
    await drain()
    expect(files.mock.calls.length, 'more than two file lists were on the wire at once').toBe(2)
    expect(asked(files), 'the two requests were not the first two torrents in order').toEqual([
      'a',
      'b',
    ])

    // One answers, one slot frees, the next torrent in order is asked.
    await act(async () => {
      pending[0]?.resolve(MOVIE)
    })
    await drain()
    expect(files.mock.calls.length, 'a freed slot was never filled').toBe(3)
    expect(asked(files)[2], 'the freed slot did not go to the next torrent in order').toBe('c')
  })

  it('a failed request is asked again only after thirty seconds', async () => {
    vi.useFakeTimers()
    const files = vi
      .fn()
      .mockRejectedValueOnce(new Error('the server said nothing'))
      .mockResolvedValue(MOVIE)
    const client = { files } as unknown as Api
    // Nothing rerenders the hook after the failure: the failure itself has to hold the retry back
    // and then let it through, rather than waiting for the screen's next second to do it.
    renderHook(() => usePlayableTorrents(client, [row('a')], true))
    await drain()
    expect(files.mock.calls.length, 'the torrent was not asked about its files').toBe(1)

    act(() => {
      vi.advanceTimersByTime(29_000)
    })
    await drain()
    expect(files.mock.calls.length, 'a failed request was retried before thirty seconds').toBe(1)

    act(() => {
      vi.advanceTimersByTime(1_000)
    })
    await drain()
    expect(files.mock.calls.length, 'a failed request was never tried again').toBe(2)
  })

  it('a failure frees its slot for the next torrent without a new list', async () => {
    const pending: { id: string; resolve: (files: FileInfo[]) => void }[] = []
    const files = vi.fn((id: string) => {
      if (id === 'a') return Promise.reject(new Error('the server said nothing'))
      return new Promise<FileInfo[]>((resolve) => {
        pending.push({ id, resolve })
      })
    })
    const client = { files } as unknown as Api
    // No rerender: the failure alone has to free the slot and ask the next torrent in order.
    renderHook(() => usePlayableTorrents(client, [row('a'), row('b'), row('c')], true))
    await drain()
    expect(asked(files), 'a failure did not free its slot for the next torrent').toEqual([
      'a',
      'b',
      'c',
    ])
  })

  it('a torrent that leaves with its request pending keeps its slot until it answers', async () => {
    const pending: { id: string; resolve: (files: FileInfo[]) => void }[] = []
    const files = vi.fn(
      (id: string) =>
        new Promise<FileInfo[]>((resolve) => {
          pending.push({ id, resolve })
        }),
    )
    const client = { files } as unknown as Api
    const { rerender } = renderHook(
      ({ rows }: { rows: TorrentRow[] }) => usePlayableTorrents(client, rows, true),
      { initialProps: { rows: [row('a'), row('b')] } },
    )
    await drain()
    expect(asked(files), 'the first two torrents were not asked').toEqual(['a', 'b'])

    // Both leave while their requests are still out, and two others arrive: the slots belong to
    // the requests on the wire, not to the rows, so nothing more may be sent.
    rerender({ rows: [row('c'), row('d')] })
    await drain()
    expect(
      files.mock.calls.length,
      'the slots of pending requests were reused after their torrents left',
    ).toBe(2)

    // The first answer releases its slot, and the next torrent in order takes it.
    await act(async () => {
      pending[0]?.resolve(MOVIE)
    })
    await drain()
    expect(files.mock.calls.length, 'a freed slot was never filled').toBe(3)
    expect(asked(files)[2], 'the freed slot did not go to the next torrent in order').toBe('c')
  })

  it('a due retry that cannot be sent yet does not re-render in a loop', async () => {
    vi.useFakeTimers()
    const pending: { id: string; resolve: (files: FileInfo[]) => void }[] = []
    const files = vi.fn((id: string) => {
      if (id === 'a') return Promise.reject(new Error('the server said nothing'))
      return new Promise<FileInfo[]>((resolve) => {
        pending.push({ id, resolve })
      })
    })
    const client = { files } as unknown as Api
    let renders = 0
    renderHook(() => {
      renders += 1
      return usePlayableTorrents(client, [row('a'), row('b'), row('c')], true)
    })
    await drain()
    // a failed, b and c are on the wire, and a's retry is thirty seconds away.
    expect(asked(files), 'the first torrents were not asked in order').toEqual(['a', 'b', 'c'])

    act(() => {
      vi.advanceTimersByTime(30_000)
    })
    await drain()
    // a is due, but both slots are busy: it has to wait for one of them rather than spin.
    const before = renders
    for (let step = 0; step < 100; step += 1) {
      act(() => {
        vi.advanceTimersByTime(1)
      })
      await drain()
    }
    expect(
      renders - before,
      'a due retry that could not be sent re-rendered in a loop',
    ).toBeLessThanOrEqual(2)
  })

  it('a late failure of a superseded request changes nothing', async () => {
    vi.useFakeTimers()
    const pending: { resolve: (files: FileInfo[]) => void; reject: (cause: unknown) => void }[] = []
    const files = vi.fn(
      () =>
        new Promise<FileInfo[]>((resolve, reject) => {
          pending.push({ resolve, reject })
        }),
    )
    const client = { files } as unknown as Api
    let renders = 0
    const { rerender, result } = renderHook(
      ({ rows }: { rows: TorrentRow[] }) => {
        renders += 1
        return usePlayableTorrents(client, rows, true)
      },
      { initialProps: { rows: [row('a')] } },
    )
    await drain()
    expect(files.mock.calls.length, 'the torrent was not asked').toBe(1)

    // It leaves while its request is out, then comes back: the old request keeps its slot, but it
    // is no longer the question being asked, so the torrent is asked again.
    rerender({ rows: [] })
    await drain()
    rerender({ rows: [row('a')] })
    await drain()
    expect(files.mock.calls.length, 'the returned torrent was not asked again').toBe(2)

    // The newer request answers; the older one then fails.
    await act(async () => {
      pending[1]?.resolve(MOVIE)
    })
    await drain()
    expect([...result.current], 'the answered torrent is not in the set').toEqual(['a'])

    await act(async () => {
      pending[0]?.reject(new Error('the old request gave up'))
    })
    await drain()

    expect([...result.current], 'a late failure took the torrent out of the set').toEqual(['a'])
    // The screen's next second, which is what used to pick the recorded failure up.
    rerender({ rows: [row('a')] })
    await drain()
    const before = renders
    act(() => {
      vi.advanceTimersByTime(60_000)
    })
    await drain()
    expect(
      files.mock.calls.length,
      'a late failure of a superseded request asked the torrent again',
    ).toBe(2)
    for (let step = 0; step < 100; step += 1) {
      act(() => {
        vi.advanceTimersByTime(1)
      })
      await drain()
    }
    expect(renders - before, 'a late failure re-rendered in a loop').toBeLessThanOrEqual(2)
  })

  it('a malformed answer frees its slot and is retried like a failure', async () => {
    // An array whose first element cannot be read: the reading throws even after `playableFiles`
    // has its own guard, which is what a value the server should never have sent does.
    const unreadable = [file(0, 'movie.mkv')]
    Object.defineProperty(unreadable, 0, {
      get() {
        throw new Error('the answer cannot be read')
      },
    })
    const files = vi.fn((id: string) => {
      if (id === 'a') return Promise.resolve(unreadable)
      if (id === 'b') return Promise.resolve({} as unknown as FileInfo[])
      return Promise.resolve(MOVIE)
    })
    const client = { files } as unknown as Api
    const { result } = renderHook(
      () => usePlayableTorrents(client, [row('a'), row('b'), row('c'), row('d')], true),
    )
    await drain()

    expect(asked(files), 'a malformed answer stalled the pump').toEqual(['a', 'b', 'c', 'd'])
    expect(
      [...result.current].sort(),
      'the torrents after the malformed answer were never read',
    ).toEqual(['c', 'd'])
  })

  it('an old request failing does not discard the newer answer', async () => {
    const pending: { resolve: (files: FileInfo[]) => void; reject: (cause: unknown) => void }[] = []
    const files = vi.fn(
      () =>
        new Promise<FileInfo[]>((resolve, reject) => {
          pending.push({ resolve, reject })
        }),
    )
    const client = { files } as unknown as Api
    const { rerender, result } = renderHook(
      ({ rows }: { rows: TorrentRow[] }) => usePlayableTorrents(client, rows, true),
      { initialProps: { rows: [row('a')] } },
    )
    await drain()
    expect(files.mock.calls.length, 'the torrent was not asked').toBe(1)

    // It leaves while its request is out, then comes back and is asked again: two requests for the
    // same torrent are on the wire, and the newer one is the question being asked.
    rerender({ rows: [] })
    await drain()
    rerender({ rows: [row('a')] })
    await drain()
    expect(files.mock.calls.length, 'the returned torrent was not asked again').toBe(2)

    // The older request fails while the newer one is still out.
    await act(async () => {
      pending[0]?.reject(new Error('the old request gave up'))
    })
    await drain()

    // The newer request then answers: the old failure must not have forgotten it.
    await act(async () => {
      pending[1]?.resolve(MOVIE)
    })
    await drain()

    expect([...result.current], 'an old failure discarded the newer answer').toEqual(['a'])
  })

  it('a torrent that left the list is forgotten', async () => {
    const { client, files } = fakeFiles(async () => MOVIE)
    const { result, rerender } = renderHook(
      ({ rows }: { rows: TorrentRow[] }) => usePlayableTorrents(client, rows, true),
      { initialProps: { rows: [row('a')] } },
    )
    await flush()
    expect(asked(files), 'the first torrent was not asked').toEqual(['a'])

    // Gone: nothing about it is kept, so the memory is bounded by the list.
    rerender({ rows: [row('b')] })
    await flush()
    expect(asked(files), 'the second torrent was not asked').toEqual(['a', 'b'])
    expect([...result.current], 'a torrent that left the list is still in the set').toEqual(['b'])

    // Back: it is a torrent the hook knows nothing about, so it is asked again.
    rerender({ rows: [row('a'), row('b')] })
    await flush()
    expect(asked(files), 'a torrent that came back was never asked again').toEqual(['a', 'b', 'a'])
    expect([...result.current].sort(), 'the returned torrent is missing from the set').toEqual([
      'a',
      'b',
    ])
  })

  it('nothing is asked while inactive', async () => {
    const { client, files } = fakeFiles(async () => MOVIE)
    const { rerender } = renderHook(
      ({ active }: { active: boolean }) => usePlayableTorrents(client, [row('a')], active),
      { initialProps: { active: false } },
    )
    await flush()
    expect(files.mock.calls.length, 'the screen asked for file lists while it was not shown').toBe(0)

    rerender({ active: true })
    await flush()
    expect(files.mock.calls.length, 'showing the screen never asked for the file list').toBe(1)
  })
})
