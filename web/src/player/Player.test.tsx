// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { Profiler, useState } from 'react'
import type { ReactNode } from 'react'
import Files from '../components/detail/Files'
import { createClient } from '../api/client'
import type { Api, FileInfo, MediaProbe, MediaTrack } from '../api/client'
import { createEngine } from './engine'
import type { EngineProbe } from './engine'
import { toSource } from './time'
import { positionKey } from './positions'
import { installDialogShim } from '../dialog-shim'
import { ConnectionContext, createConnection } from '../connection'
import Player, { CHROME_HIDE_MS } from './Player'
import { createDownloads, DesktopDownloadContext } from '../desktopDownload'
import type { DesktopDownload, DownloadProgress } from '../desktopDownload'
import { DesktopPlayerContext } from '../desktopPlayer'
import type { DesktopPlayer } from '../desktopPlayer'
import {
  FakeBody,
  FakeMediaSource,
  FakeSourceBuffer,
  fakeDeps,
  fakeFetch,
  fakeVideo,
  fakeVideoBeforeMetadata,
  makeVideoPlayable,
  makeVideoSeekable,
  setElementError,
} from './testing'
import { FOCUSABLE_SELECTOR, MODAL_CENTRED } from '../modal'
import { KEY_BINDINGS } from '../keys'
import { lastInputWasKeyboard, setInputModalityForTest, watchInputModality } from '../inputModality'


installDialogShim()

afterEach(cleanup)

// The player's arrows are the seek and volume shortcuts unless the page is in key navigation. The
// default for every test here is the pointer's; the tests that walk the controls set the modality
// themselves (`setInputModalityForTest`), and the one that drives the real watcher says so.
beforeEach(() => {
  setInputModalityForTest(false)
})

/**
 * The menu-fit hook reads the natural width of an open menu from its own rect
 * (`getBoundingClientRect().width`, the fraction an integer `offsetWidth` would round away)
 * and its natural height from the scroll metrics, and jsdom lays out nothing: it reports 0 for
 * all of them. The getters the `beforeEach` below puts on stand in for the laid-out size: an
 * element reports the size a test gave it through its `data-natural-width` /
 * `data-natural-height` attributes, or the fixture sizes a test armed below, and every other
 * element reports 0, which is what jsdom reports anyway. The vertical border
 * (`offsetHeight - clientHeight`) is zero in these stubs, so the natural height the hook reads
 * is the `scrollHeight`. The menu's rect width comes from `data-rect-width` or the fixture's
 * armed width; the elements a test stubs with `stubRect` keep their own rect.
 *
 * Every stub goes on over a captured original and comes off after the test (`restoreLayout`
 * in the `afterEach` below, which walks the captures in reverse), so a test's own stub of one
 * of them cannot leak into the next. The document element's client size is stood in for the
 * same way: the viewport the hook bounds the menu with, 1024 by 768, which jsdom otherwise
 * reports as 0.
 */
let menuNaturalWidth = 0
let menuNaturalHeight = 0

let layoutCaptured: Array<[object, string, PropertyDescriptor | undefined]> = []

/** Capture the original of `name` on `target`, then put the stub on. */
function captureLayout(target: object, name: string, descriptor: PropertyDescriptor): void {
  layoutCaptured.push([target, name, Object.getOwnPropertyDescriptor(target, name)])
  Object.defineProperty(target, name, descriptor)
}

/** Put every captured original back (an absent original means the stub was an own property:
 *  it comes off by deletion, and the prototype chain answers again). The walk runs in reverse:
 *  a property stubbed twice in one test goes back to the original, not to the first stub. */
function restoreLayout(): void {
  for (const [target, name, descriptor] of [...layoutCaptured].reverse()) {
    if (descriptor === undefined) {
      delete (target as Record<string, unknown>)[name]
    } else {
      Object.defineProperty(target, name, descriptor)
    }
  }
  layoutCaptured = []
}

/** The whole `DOMRect` of a stub: every field, so the hook reads it as Chrome's. */
function rectOf(stub: {
  left: number
  top: number
  right: number
  bottom: number
}): DOMRect {
  const rect = {
    left: stub.left,
    top: stub.top,
    right: stub.right,
    bottom: stub.bottom,
    x: stub.left,
    y: stub.top,
    width: stub.right - stub.left,
    height: stub.bottom - stub.top,
    toJSON(): Record<string, number> {
      return {
        left: stub.left,
        top: stub.top,
        right: stub.right,
        bottom: stub.bottom,
        x: stub.left,
        y: stub.top,
        width: stub.right - stub.left,
        height: stub.bottom - stub.top,
      }
    },
  }
  return rect as DOMRect
}

/** The rect a test gives an element: jsdom lays out nothing, so every rect is zero unless a
 *  test stands in for the one Chrome would compute. The closure reads the stub object. */
function stubRect(
  element: HTMLElement,
  stub: { left: number; top: number; right: number; bottom: number },
): void {
  element.getBoundingClientRect = (): DOMRect => rectOf(stub)
}

// jsdom's `URL.createObjectURL` takes a `Blob` and will not take a `MediaSource`, so the engine's
// object-URL path is stood in for: it makes a `blob:` url and remembers it so a test can read it back.
const objectUrls: string[] = []
let objectUrlCount = 0
const revokeObjectUrls: string[] = []
let createObjectUrlCalls = 0
// Every media source the player's engine makes, in order, so a test can reach the buffers of the
// engine a render started (and of the one an audio retry starts).
const mediaSources: FakeMediaSource[] = []
beforeEach(() => {
  objectUrlCount = 0
  createObjectUrlCalls = 0
  objectUrls.length = 0
  revokeObjectUrls.length = 0
  mediaSources.length = 0
  menuNaturalWidth = 0
  menuNaturalHeight = 0
  captureLayout(HTMLElement.prototype, 'getBoundingClientRect', {
    configurable: true,
    writable: true,
    value(this: HTMLElement): DOMRect {
      const width = Number(this.getAttribute('data-rect-width') ?? menuNaturalWidth)
      return rectOf({ left: 0, top: 0, right: width, bottom: 0 })
    },
  })
  captureLayout(HTMLElement.prototype, 'offsetWidth', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.getAttribute('data-natural-width') ?? menuNaturalWidth)
    },
  })
  captureLayout(HTMLElement.prototype, 'offsetHeight', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.getAttribute('data-natural-height') ?? menuNaturalHeight)
    },
  })
  captureLayout(HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.getAttribute('data-natural-height') ?? menuNaturalHeight)
    },
  })
  captureLayout(HTMLElement.prototype, 'scrollHeight', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.getAttribute('data-natural-height') ?? menuNaturalHeight)
    },
  })
  captureLayout(document.documentElement, 'clientWidth', {
    configurable: true,
    get: () => 1024,
  })
  captureLayout(document.documentElement, 'clientHeight', {
    configurable: true,
    get: () => 768,
  })
  // jsdom has no `MediaSource`, so the player's `chooseTracks` would answer `unplayable` for
  // everything. The stub is a `FakeMediaSource` with a browser-shaped `isTypeSupported`: it takes
  // the codecs a real browser takes (h264, aac, opus, vp8, vp9) and refuses the rest (hevc), which
  // is what the unplayable test needs. It is constructible, so the engine the player makes for a
  // `remux` choice can open it and feed it.
  class BrowserMediaSource extends FakeMediaSource {
    static isTypeSupported(mime: string): boolean {
      return /avc1|mp4a|opus|vp8|vp9/.test(mime)
    }
    constructor() {
      super()
      mediaSources.push(this)
    }
  }
  vi.stubGlobal('MediaSource', BrowserMediaSource)
  vi.stubGlobal('URL', {
    ...URL,
    createObjectURL: () => {
      createObjectUrlCalls += 1
      const url = `blob:fake/${objectUrlCount}`
      objectUrlCount += 1
      objectUrls.push(url)
      return url
    },
    revokeObjectURL: (url: string) => {
      revokeObjectUrls.push(url)
    },
  })
  // jsdom has no `VTTCue`, and its `addTextTrack` is not implemented: the player's subtitle path
  // builds cues and adds tracks, so both are stood in for with the minimal surface the player uses.
  class FakeVTTCue {
    startTime: number
    endTime: number
    text: string
    constructor(startTime: number, endTime: number, text: string) {
      this.startTime = startTime
      this.endTime = endTime
      this.text = text
    }
  }
  vi.stubGlobal('VTTCue', FakeVTTCue)
  // jsdom's `addTextTrack` is not implemented, and its `textTracks` list is not populated by a
  // working `addTextTrack`. The shim keeps the tracks on the element and exposes them through the
  // element's `textTracks` getter, so the player's reads of `video.textTracks` see them.
  const originalGetTextTracks = Object.getOwnPropertyDescriptor(
    HTMLMediaElement.prototype,
    'textTracks',
  )
  const tracksGetter =
    originalGetTextTracks?.get ??
    (() => {
      const list: { length: number } = { length: 0 }
      return list
    })
  HTMLMediaElement.prototype.addTextTrack = function (
    this: HTMLMediaElement,
    kind: TextTrackKind,
    label: string,
    language?: string,
  ): TextTrack {
    const element = this as unknown as { _tracks?: TextTrack[] }
    const tracks = element._tracks ?? []
    const held: unknown[] = []
    const track = {
      kind,
      label,
      language: language ?? '',
      mode: 'disabled' as TextTrackMode,
      cues: held,
      addCue(cue: unknown): void {
        held.push(cue)
      },
    } as unknown as TextTrack
    // The browser's `TextTrack.id` is a getter with no setter: writing it throws, the way a
    // module (strict mode) throws on a read-only property. The fake is at least as strict, so a
    // player that keys its tracks by `id` is caught here the way a browser would catch it.
    Object.defineProperty(track, 'id', {
      get(): string {
        return ''
      },
      configurable: true,
    })
    tracks.push(track)
    element._tracks = tracks
    return track
  }
  // Expose the tracks through the element's `textTracks` getter.
  if (originalGetTextTracks !== undefined) {
    Object.defineProperty(HTMLMediaElement.prototype, 'textTracks', {
      configurable: true,
      get(): { length: number } & Record<string, TextTrack> {
        const element = this as unknown as { _tracks?: TextTrack[] }
        const tracks = element._tracks ?? []
        const list = tracksGetter.call(this) as { length: number } & Record<string, TextTrack>
        for (let i = 0; i < tracks.length; i += 1) list[i] = tracks[i]
        list.length = tracks.length
        return list
      },
    })
  }
})
afterEach(() => {
  vi.unstubAllGlobals()
  restoreLayout()
})

/** One file of the fixture's shape: the probe the tests build their assertions on. */
function track(over: Partial<MediaTrack> & { id: number; kind: MediaTrack['kind'] }): MediaTrack {
  return {
    codec: 'h264',
    mime_codecs: ['avc1.64000A'],
    language: null,
    name: null,
    default: false,
    forced: false,
    text: false,
    ...over,
  }
}

/** The probe the fixtures answer: a 4 s file with a 1 s offset, five tracks, and one external subtitle. */
const PROBE: MediaProbe = {
  container: 'matroska',
  duration_ms: 4000,
  time_offset_ms: 1000,
  tracks: [
    track({ id: 1, kind: 'video', codec: 'h264', mime_codecs: ['avc1.64000A'], default: true }),
    track({ id: 2, kind: 'audio', codec: 'aac', mime_codecs: ['mp4a.40.2'], language: 'eng', default: true }),
    track({ id: 3, kind: 'audio', codec: 'opus', mime_codecs: ['opus'], language: 'ita' }),
    track({ id: 4, kind: 'subtitle', codec: 'srt', language: 'eng', text: true }),
    track({ id: 5, kind: 'subtitle', codec: 'hdmv_pgs_subtitle', language: 'ita', text: false }),
  ],
  external_subtitles: [{ file: 3, name: 'movie.ita.srt', format: 'srt' }],
}

/** A client that answers the probe and the stream token, and records the calls it is given. */
function probeClient(probe: MediaProbe = PROBE, cues: import('../api/client').Cue[] = []): {
  client: import('../api/client').Api
  tokenCalls(): number
} {
  let tokenCalls = 0
  const client = {
    probe: async () => probe,
    cues: async () => ({ cues }),
    subtitleFile: async () => ({ cues }),
    streamToken: async () => {
      tokenCalls += 1
      return '/api/v1/stream/t?token=abc'
    },
    mediaStreamUrl: () => '/api/v1/media/x',
    mediaStreamHeaders: () => ({}),
    torrents: async () => [],
    torrent: async () => ({}),
    files: async () => [],
    peers: async () => [],
    trackers: async () => [],
    pieces: async () => ({ num_pieces: 0, have: '' }),
    session: async () => ({}),
    pause: async () => {},
    resume: async () => {},
    remove: async () => {},
    addMagnet: async () => ({}),
    addFile: async () => ({}),
    roots: async () => [],
    list: async () => ({ path: '', dirs: [] }),
  } as unknown as import('../api/client').Api
  return { client, tokenCalls: () => tokenCalls }
}

/** Let the fakes' async work - the probe, the `sourceopen`, the `updateend`, the bodies - land. */
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0))
  })
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0))
  })
}



const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms))

/** The audio mime the player would give a track, for the engine tests that switch the audio. */
function audioMimeFor(track: MediaTrack): string | null {
  for (const codec of track.mime_codecs) {
    if (/mp4a|opus/.test(codec)) return `audio/mp4; codecs="${codec}"`
  }
  return null
}

/** The probe the engine tests hand the engine: the fixture's video and English audio. */
function engineProbe(over: Partial<EngineProbe> = {}): EngineProbe {
  return {
    offsetMs: 1000,
    durationMs: 4000,
    video: PROBE.tracks[0] as MediaTrack,
    videoMime: 'video/mp4; codecs="avc1.64000A"',
    audio: PROBE.tracks[1] as MediaTrack,
    audioMime: 'audio/mp4; codecs="mp4a.40.2"',
    mimeFor: audioMimeFor,
    ...over,
  }
}

/** Set a fake buffer's ranges by hand, the way a test puts the buffer in a shape it needs. */
function setRanges(buffer: FakeSourceBuffer, ranges: [number, number][]): void {
  ;(buffer as unknown as { _buffered: [number, number][] })._buffered = ranges
}

/**
 * An engine over a fresh source, video element and fetch. The video's first fetch answers at 0
 * and every later one at `restartMs`, so a seek's restart lands where the test asked; each fetch
 * gets a fresh body, read back from `recorder.callsFor`.
 */
async function openEngine(over: Partial<EngineProbe> = {}, restartMs = 19_000) {
  const source = new FakeMediaSource()
  const recorder = fakeFetch()
  let videoCalls = 0
  recorder.answer('/tracks/1/stream', () => {
    videoCalls += 1
    return { startMs: videoCalls === 1 ? 0 : restartMs, body: () => new FakeBody() }
  })
  recorder.answer('/tracks/2/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
  recorder.answer('/tracks/3/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
  const video = fakeVideo()
  document.body.appendChild(video)
  const engine = createEngine(video, { id: 'a', file: 0 }, engineProbe(over), fakeDeps(source, recorder))
  source.open()
  await settle()
  const body = (track: number, index = -1): FakeBody => {
    const call = recorder.callsFor(`/tracks/${track}/stream`).at(index)
    if (call?.body === undefined || call.body === null) throw new Error(`no body for track ${track}`)
    return call.body
  }
  const close = (): void => {
    engine.destroy()
    document.body.removeChild(video)
  }
  return {
    source,
    recorder,
    video,
    engine,
    videoBuffer: source.activeSourceBuffers[0] as FakeSourceBuffer,
    audioBuffer: source.activeSourceBuffers[1] as FakeSourceBuffer,
    body,
    close,
  }
}

function fileInfo(index: number, path: string): FileInfo {
  return { index, path, len: 1_048_576, downloaded: 524_288, priority: 'normal', pad: false }
}

describe('the Files tab', () => {
  it('opens from the Files tab', () => {
    const files = [fileInfo(0, 'movie.mkv'), fileInfo(1, 'notes.txt')]
    let played = -1
    render(
      <Files
        files={files}
        viewportHeight={200}
        id="a"
        onPlay={(index) => {
          played = index
        }}
      />,
    )
    const mkvRow = screen.getByText('movie.mkv').closest('tr')
    const txtRow = screen.getByText('notes.txt').closest('tr')
    // Each row's button is named after the file the row shows, so a screen reader's list of
    // buttons tells the rows apart.
    const mkvButton = mkvRow?.querySelector('button[aria-label="Play movie.mkv"]')
    expect(mkvButton !== null && mkvButton !== undefined, 'a .mkv row has no Play button named after its file').toBe(true)
    expect(txtRow?.querySelector('button') === null, 'a .txt row has a Play button').toBe(true)
    fireEvent.click(mkvButton as HTMLElement)
    expect(played === 0, 'clicking Play did not open the player on the right file').toBe(true)
  })
})

describe('the player', () => {
  it('opens centred in the window', () => {
    // Preflight zeroes the `margin: auto` a browser centres a modal with; the shared class puts it back.
    const { client } = probeClient()
    render(<Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />)
    const dialog = document.querySelector('dialog')
    expect(dialog, 'the player is not a dialog').not.toBeNull()
    expect(dialog!.className.split(' ')).toContain(MODAL_CENTRED)
    expect(dialog!.className.split(' '), 'the player lost its phone margin').toContain('max-[640px]:m-0')
  })

  it('lists audio and subtitle choices', async () => {
    const { client } = probeClient()
    render(<Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />)
    await settle()

    const audio = screen.getByRole('button', { name: 'Audio' })
    fireEvent.click(audio)
    await settle()
    const audioOptions = screen.getAllByRole('option')
    const audioTexts = audioOptions.map((option) => option.textContent ?? '')
    expect(
      audioTexts.some((text) => text.startsWith('eng')) &&
        audioTexts.some((text) => text.startsWith('ita')),
      'the Audio menu did not list both the English and the Italian tracks',
    ).toBe(true)
    const listbox = screen.getByRole('listbox', { name: 'Audio' })
    fireEvent.keyDown(listbox, { key: 'Escape' })
    await settle()

    const subtitles = screen.getByRole('button', { name: 'Subtitles' })
    fireEvent.click(subtitles)
    await settle()
    const listbox2 = screen.getByRole('listbox', { name: 'Subtitles' })
    const subOptions = Array.from(listbox2.querySelectorAll('[role="option"]'))
    const subTexts = subOptions.map((option) => option.textContent ?? '')
    expect(subTexts.includes('Off'), 'the Subtitles menu has no Off entry').toBe(true)
    expect(
      subTexts.some((text) => text.startsWith('eng')) &&
        subTexts.some((text) => text.startsWith('ita')) &&
        subTexts.includes('movie.ita.srt'),
      'the Subtitles menu did not list the text tracks and the external file',
    ).toBe(true)
    const pgs = subOptions.find((option) => (option as HTMLButtonElement).disabled === true)
    expect(pgs !== undefined, 'the PGS track is not listed disabled').toBe(true)
    expect(
      (pgs?.textContent ?? '').includes('Image subtitles cannot be shown here.'),
      'the PGS track does not say why it cannot be shown',
    ).toBe(true)
  })

  it('the_subtitles_menu_stays_inside_the_player_when_its_button_is_at_the_right_edge', async () => {
    const { client } = probeClient()
    const { container } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const dialog = container.querySelector('dialog') as HTMLElement
    const frame = dialog.querySelector('[data-player-frame]') as HTMLElement
    const subtitles = screen.getByRole('button', { name: 'Subtitles' })
    const wrapper = subtitles.parentElement as HTMLElement
    // The TV case: the player is 960 wide (frame and dialog alike), the Subtitles button sits
    // at its right edge (880..960), and the menu is 320 wide - wider than the room to the
    // button's left. The dialog clips what leaves it (`overflow-hidden`, a Tailwind class
    // jsdom's computed style does not know, so the test puts it on the element), and the
    // viewport is the browser's 1024 by 768.
    stubRect(dialog, { left: 0, top: 0, right: 960, bottom: 700 })
    stubRect(frame, { left: 0, top: 0, right: 960, bottom: 700 })
    const wrapperStub = { left: 880, top: 640, right: 960, bottom: 672 }
    stubRect(wrapper, wrapperStub)
    stubRect(subtitles, wrapperStub)
    dialog.style.overflow = 'hidden'
    menuNaturalWidth = 320
    menuNaturalHeight = 120
    fireEvent.click(subtitles)
    await settle()
    const listbox = screen.getByRole('listbox', { name: 'Subtitles' })
    // The menu opens above the button, its right edge kept inside the dialog's margin: the
    // listbox's left, the wrapper's left and the menu's width together reach at most 952.
    const rightEdge = parseFloat(listbox.style.left) + wrapperStub.left + 320
    expect(rightEdge <= 960 - 8, 'the subtitles menu is cut off on the right').toBe(true)
  })

  it('an_opened_menu_is_not_hidden_when_it_takes_the_focus', async () => {
    const { client } = probeClient()
    render(<Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />)
    await settle()
    // The focus a menu takes when it opens, and the menu's visibility at that very moment:
    // opening is a discrete update, React flushes the passive effects of that commit before it
    // renders the placement the layout effect scheduled, and Chrome refuses to focus a hidden
    // element. jsdom ignores visibility, so the spy is what sees it.
    const recorded: string[] = []
    const originalFocus = HTMLElement.prototype.focus
    HTMLElement.prototype.focus = function (this: HTMLElement): void {
      const listbox = this.closest<HTMLElement>('[role="listbox"]')
      if (listbox !== null) recorded.push(listbox.style.visibility)
      originalFocus.call(this)
    }
    try {
      fireEvent.click(screen.getByRole('button', { name: 'Subtitles' }))
      await settle()
    } finally {
      HTMLElement.prototype.focus = originalFocus
    }
    expect(recorded.length, 'no option took the focus when the menu opened').toBeGreaterThan(0)
    expect(
      recorded.every((visibility) => visibility !== 'hidden'),
      'the menu took the focus while hidden',
    ).toBe(true)
  })

  it('unplayable shows the message and Download', async () => {
    const unplayable: MediaProbe = {
      ...PROBE,
      tracks: [track({ id: 1, kind: 'video', codec: 'hevc', mime_codecs: ['hvc1.1.6.L93.B8'] })],
    }
    // The player's real `streamToken`, over the fake `fetch`: the probe is answered by the
    // test's client, and the `Download` click asks the token route through the same fake, which
    // the test reads back. The token route is answered with the path the anchor follows.
    const recorder = fakeFetch()
    recorder.answer('/api/v1/stream-tokens', {
      status: 200,
      json: { path: '/api/v1/stream/x?token=abc' },
    })
    const client: Api = {
      ...(createClient(recorder.fetch, () => null, () => 0, () => {}) as Api),
      probe: async () => unplayable,
      cues: async () => ({ cues: [] }),
      subtitleFile: async () => ({ cues: [] }),
    }
    render(<Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />)
    await settle()

    expect(
      screen.getByText('This browser cannot play hevc video.') !== null,
      'the unplayable player did not say which codec it cannot play',
    ).toBe(true)
    const tokensBefore = recorder.callsFor('/api/v1/stream-tokens').length
    expect(tokensBefore, 'the token was fetched before the click').toBe(0)
    // The path the token route answers is the one the `<a download>` follows: a temporary anchor
    // is made, pointed at it, clicked, and removed, so the test reads it off the click.
    let followed = ''
    const originalClick = HTMLAnchorElement.prototype.click
    ;(HTMLAnchorElement.prototype as unknown as { click(): void }).click = function (this: HTMLAnchorElement) {
      followed = this.href
      return originalClick.call(this)
    }
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))
    await settle()
    ;(HTMLAnchorElement.prototype as unknown as { click(): void }).click = originalClick
    // Exactly one `POST /api/v1/stream-tokens`, and the returned path is the one followed.
    const tokenCalls = recorder.callsFor('/api/v1/stream-tokens')
    expect(tokenCalls.length, 'Download did not ask for a stream token').toBe(1)
    expect(tokenCalls[0]?.method, 'the token was not asked with a POST').toBe('POST')
    expect(
      followed.includes('/api/v1/stream/x?token=abc'),
      `the anchor did not follow the returned path (got ${followed})`,
    ).toBe(true)
  })

  it('download in the desktop app asks where to save before the token, and clicks no link', async () => {
    // In the app the token route answers an absolute address on the engine's own origin, which is
    // not the page's. Clicking it would navigate the whole window to the media address, so the
    // shell saves it. The save dialog is answered before the token is asked for: the token lives
    // 60 seconds, and a person can take longer than that to choose a folder.
    const unplayable: MediaProbe = {
      ...PROBE,
      tracks: [track({ id: 1, kind: 'video', codec: 'hevc', mime_codecs: ['hvc1.1.6.L93.B8'] })],
    }
    const address = 'http://127.0.0.1:53211/api/v1/torrents/abc/files/0/stream?token=abc'
    const order: string[] = []
    let answerDialog: (handle: string | null) => void = () => {}
    const recorder = fakeFetch()
    const client: Api = {
      ...(createClient(recorder.fetch, () => null, () => 0, () => {}) as Api),
      probe: async () => unplayable,
      cues: async () => ({ cues: [] }),
      subtitleFile: async () => ({ cues: [] }),
      streamToken: async () => {
        order.push('token')
        return address
      },
    }
    const saved: Array<[string, string]> = []
    const shell = createDownloads(
      (name: string) =>
        new Promise<string | null>((resolve) => {
          order.push(`dialog ${name}`)
          answerDialog = (handle) => {
            order.push('dialog answered')
            resolve(handle)
          }
        }),
      async (handle: string, url: string) => {
        order.push('save')
        saved.push([handle, url])
      },
      async () => {},
    )
    const clicked: string[] = []
    const originalClick = HTMLAnchorElement.prototype.click
    ;(HTMLAnchorElement.prototype as unknown as { click(): void }).click = function (this: HTMLAnchorElement) {
      clicked.push(this.href)
    }
    try {
      render(
        <DesktopDownloadContext.Provider value={shell}>
          <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />
        </DesktopDownloadContext.Provider>,
      )
      await settle()
      fireEvent.click(screen.getByRole('button', { name: 'Download' }))
      await settle()
      expect(order, 'the token was asked for while the dialog was open').toEqual(['dialog movie.mkv'])
      await act(async () => answerDialog('place-1'))
      await settle()

      // Cancelled: no token at all.
      fireEvent.click(screen.getByRole('button', { name: 'Download' }))
      await settle()
      await act(async () => answerDialog(null))
      await settle()
    } finally {
      ;(HTMLAnchorElement.prototype as unknown as { click(): void }).click = originalClick
    }
    expect(order).toEqual(['dialog movie.mkv', 'dialog answered', 'token', 'save', 'dialog movie.mkv', 'dialog answered'])
    expect(clicked, 'a link was clicked').toEqual([])
    expect(saved, 'the shell was not asked to save the file').toEqual([['place-1', address]])
  })

  it('download of a cross-origin address with no shell says so and clicks nothing', async () => {
    const unplayable: MediaProbe = {
      ...PROBE,
      tracks: [track({ id: 1, kind: 'video', codec: 'hevc', mime_codecs: ['hvc1.1.6.L93.B8'] })],
    }
    const recorder = fakeFetch()
    const client: Api = {
      ...(createClient(recorder.fetch, () => null, () => 0, () => {}) as Api),
      probe: async () => unplayable,
      cues: async () => ({ cues: [] }),
      subtitleFile: async () => ({ cues: [] }),
      streamToken: async () => 'http://127.0.0.1:53211/api/v1/torrents/abc/files/0/stream?token=abc',
    }
    const clicked: string[] = []
    const originalClick = HTMLAnchorElement.prototype.click
    ;(HTMLAnchorElement.prototype as unknown as { click(): void }).click = function (this: HTMLAnchorElement) {
      clicked.push(this.href)
    }
    try {
      render(<Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />)
      await settle()
      fireEvent.click(screen.getByRole('button', { name: 'Download' }))
      await settle()
    } finally {
      ;(HTMLAnchorElement.prototype as unknown as { click(): void }).click = originalClick
    }
    expect(clicked, 'a link was clicked').toEqual([])
    expect(screen.getByRole('alert').textContent).toBe('This file cannot be downloaded here.')
  })

  /** One save the test drives by hand. */
  interface HeldSave {
    url: string
    progress: (progress: DownloadProgress) => void
    saved: () => void
    failed: (line: string) => void
  }

  /** The downloads tests' stand-in shell: a real download store (`createDownloads`) over saves the
   * test drives by hand. `held` collects them: `progress` reports bytes, `saved` and `failed` end
   * the download. */
  function downloadShell(): {
    shell: DesktopDownload
    held: HeldSave[]
    chooses: string[]
    cancels: string[]
  } {
    const held: HeldSave[] = []
    const chooses: string[] = []
    const cancels: string[] = []
    const shell = createDownloads(
      async (name: string) => {
        chooses.push(name)
        return 'place-1'
      },
      (_handle: string, url: string, onProgress: (progress: DownloadProgress) => void) =>
        new Promise<void>((resolve, reject) => {
          held.push({
            url,
            progress: onProgress,
            saved: () => {
              resolve()
            },
            failed: (line: string) => {
              reject(line)
            },
          })
        }),
      async (handle: string) => {
        cancels.push(handle)
      },
    )
    return { shell, held, chooses, cancels }
  }

  /** The shell, the store, and the hevc file the Download button lives on: the unplayable screen. */
  function downloadHarness(): {
    shell: DesktopDownload
    client: Api
    held: HeldSave[]
    chooses: string[]
    cancels: string[]
  } {
    const unplayable: MediaProbe = {
      ...PROBE,
      tracks: [track({ id: 1, kind: 'video', codec: 'hevc', mime_codecs: ['hvc1.1.6.L93.B8'] })],
    }
    return { ...downloadShell(), client: probeClient(unplayable).client }
  }

  /** The player opens and closes again on the same store: a download lives above it, not inside it. */
  function Harness({ shell, client }: { shell: DesktopDownload; client: Api }) {
    const [open, setOpen] = useState(true)
    return (
      <DesktopDownloadContext.Provider value={shell}>
        {open ? (
          <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => setOpen(false)} />
        ) : (
          <button type="button" onClick={() => setOpen(true)}>Open player</button>
        )}
      </DesktopDownloadContext.Provider>
    )
  }

  it('download shows its progress', async () => {
    // Sizes chosen so the formats land where the copy reads: 1.2 GiB of 2.9 GiB, 42%.
    const SIZE = 3_113_851_290
    const WRITTEN = 1_307_713_542
    const { shell, held, client } = downloadHarness()
    render(<Harness shell={shell} client={client} />)
    await settle()
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))
    await settle()
    expect(held.length, 'the shell was not asked to save').toBe(1)
    act(() => {
      held[0]!.progress({ received: 0, total: SIZE })
    })
    expect(
      screen.getByText('Downloading 0% (0 B of 2.9 GiB)') !== null,
      'the start of the download was not shown',
    ).toBe(true)
    act(() => {
      held[0]!.progress({ received: WRITTEN, total: SIZE })
    })
    expect(
      screen.getByText('Downloading 42% (1.2 GiB of 2.9 GiB)') !== null,
      'the download did not show its progress',
    ).toBe(true)
    expect(
      screen.queryByRole('button', { name: 'Download' }),
      'Download stayed on screen while the file was downloading',
    ).toBeNull()
    const bar = screen.getByLabelText('Download progress')
    expect(bar.tagName).toBe('PROGRESS')
    expect(bar.getAttribute('value'), 'the progress bar got no value').toBe(String(WRITTEN))
    expect(bar.getAttribute('max'), 'the progress bar got no max').toBe(String(SIZE))
    const line = screen.getByText('Downloading 42% (1.2 GiB of 2.9 GiB)')
    expect(line.getAttribute('role'), 'the progress line sits in a live region').toBeNull()
    expect(line.getAttribute('aria-live'), 'the progress line announces on every update').toBeNull()
    act(() => {
      held[0]!.saved()
    })
    await settle()
    expect(
      screen.getByText('Saved.') !== null,
      'the saved file was not announced',
    ).toBe(true)
    expect(screen.getByText('Saved.').getAttribute('role'), 'Saved. is not announced politely').toBe('status')
    expect(
      screen.getByRole('button', { name: 'Download' }) !== null,
      'the Download button did not come back',
    ).toBe(true)
  })

  it('download without a size shows bytes only', async () => {
    const WRITTEN = 1_307_713_542
    const { shell, held, client } = downloadHarness()
    render(<Harness shell={shell} client={client} />)
    await settle()
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))
    await settle()
    act(() => {
      held[0]!.progress({ received: WRITTEN, total: null })
    })
    expect(
      screen.getByText('Downloading 1.2 GiB') !== null,
      'the download with no size did not say the bytes alone',
    ).toBe(true)
    expect(
      screen.getByText('Downloading 1.2 GiB').textContent,
      'a percent crept into a size-less download',
    ).toBe('Downloading 1.2 GiB')
    const bar = screen.getByLabelText('Download progress')
    expect(bar.tagName).toBe('PROGRESS')
    expect(bar.getAttribute('value'), 'a size-less download got a value').toBeNull()
    expect(bar.getAttribute('max'), 'a size-less download got a max').toBeNull()
  })

  it('cancel download asks the shell and says so', async () => {
    const { shell, held, cancels, client } = downloadHarness()
    render(<Harness shell={shell} client={client} />)
    await settle()
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))
    await settle()
    act(() => {
      held[0]!.progress({ received: 4096, total: 65_536 })
    })
    fireEvent.click(screen.getByRole('button', { name: 'Cancel download' }))
    await settle()
    expect(cancels, 'the shell was not asked to stop the download by its handle').toEqual(['place-1'])
    act(() => {
      held[0]!.failed('Download cancelled.')
    })
    await settle()
    const line = screen.getByText('Download cancelled.')
    expect(line.getAttribute('role'), 'the cancel is not announced politely').toBe('status')
    expect(line.className.includes('text-muted'), 'the cancel line is not muted').toBe(true)
    expect(line.className.includes('text-error'), 'the cancel line wears the error colour').toBe(false)
    expect(screen.queryByRole('alert'), 'the cancel went to the failure alert').toBeNull()
    expect(
      screen.getByRole('button', { name: 'Download' }) !== null,
      'the Download button did not come back',
    ).toBe(true)
  })

  it('closing the player keeps the download', async () => {
    const { shell, held, cancels, client } = downloadHarness()
    render(<Harness shell={shell} client={client} />)
    await settle()
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))
    await settle()
    act(() => {
      held[0]!.progress({ received: 1_307_713_542, total: null })
    })
    fireEvent.click(screen.getByRole('button', { name: 'Close player' }))
    expect(screen.queryByRole('dialog'), 'the player did not close').toBeNull()
    expect(cancels, 'closing the player cancelled the download').toEqual([])
    // The download goes on with the player gone, and its bytes keep landing in the store.
    act(() => {
      held[0]!.progress({ received: 1_610_612_736, total: null })
    })
    fireEvent.click(screen.getByRole('button', { name: 'Open player' }))
    await settle()
    expect(
      screen.getByText('Downloading 1.5 GiB') !== null,
      'reopening the player did not show where the download got to',
    ).toBe(true)
    expect(
      screen.queryByRole('button', { name: 'Download' }),
      'Download came back while the file was still downloading',
    ).toBeNull()
    expect(cancels, 'reopening changed nothing the shell was asked for').toEqual([])
    act(() => {
      held[0]!.saved()
    })
    await settle()
    expect(screen.getByText('Saved.') !== null, 'the save that finished while closed was not said').toBe(true)
    expect(screen.getByRole('button', { name: 'Download' }) !== null).toBe(true)
  })

  it('a file that is downloading cannot be downloaded twice', async () => {
    const { shell, held, chooses, client } = downloadHarness()
    render(<Harness shell={shell} client={client} />)
    await settle()
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))
    await settle()
    expect(
      screen.queryByRole('button', { name: 'Download' }),
      'Download offered a second start while the file was downloading',
    ).toBeNull()
    // A failure is the shell's line in the alert, and Download comes back for another go.
    act(() => {
      held[0]!.failed('The download broke off.')
    })
    await settle()
    expect(screen.getByRole('alert').textContent).toBe('The download broke off.')
    expect(
      screen.getByRole('button', { name: 'Download' }) !== null,
      'a failed download left no way to try again',
    ).toBe(true)
    // Starting again and closing the player: the reopened player shows the same download running,
    // not a fresh start, and no second save was asked for.
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))
    await settle()
    expect(held.length, 'the second download did not start').toBe(2)
    fireEvent.click(screen.getByRole('button', { name: 'Close player' }))
    fireEvent.click(screen.getByRole('button', { name: 'Open player' }))
    await settle()
    expect(
      screen.getByRole('button', { name: 'Cancel download' }) !== null,
      'the reopened player does not offer to cancel the running download',
    ).toBe(true)
    expect(
      screen.queryByRole('button', { name: 'Download' }),
      'the reopened player offered a start for a file that is still downloading',
    ).toBeNull()
    expect(held.length, 'a second download was started for the file').toBe(2)
    expect(chooses.length, 'the place was chosen more than twice for the file').toBe(2)
  })

  it('a file whose save dialog is open cannot be downloaded twice', async () => {
    // The store records the save from the moment the dialog is asked, not from the moment it is
    // answered: a player opened while an unanswered dialog stands must not start a second one.
    const unplayable: MediaProbe = {
      ...PROBE,
      tracks: [track({ id: 1, kind: 'video', codec: 'hevc', mime_codecs: ['hvc1.1.6.L93.B8'] })],
    }
    const { client } = probeClient(unplayable)
    const held: HeldSave[] = []
    const chooses: string[] = []
    let answer: (place: string | null) => void = () => {}
    const shell = createDownloads(
      (name: string) =>
        new Promise<string | null>((resolve) => {
          chooses.push(name)
          answer = resolve
        }),
      (_handle: string, url: string, onProgress: (progress: DownloadProgress) => void) =>
        new Promise<void>((resolve, reject) => {
          held.push({
            url,
            progress: onProgress,
            saved: () => {
              resolve()
            },
            failed: (line: string) => {
              reject(line)
            },
          })
        }),
      async () => {},
    )
    render(<Harness shell={shell} client={client} />)
    await settle()
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))
    await settle()
    expect(chooses.length, 'no save dialog was opened').toBe(1)
    // The player closes and opens again on the same store while that dialog is still open.
    fireEvent.click(screen.getByRole('button', { name: 'Close player' }))
    fireEvent.click(screen.getByRole('button', { name: 'Open player' }))
    await settle()
    const offered = screen.getByRole<HTMLButtonElement>('button', { name: 'Download' })
    expect(offered.disabled, 'a second start was offered while the dialog was open').toBe(true)
    fireEvent.click(offered)
    await settle()
    expect(chooses.length, 'a second save dialog was opened for the same file').toBe(1)
    // Answered with no place, the file is downloadable again.
    await act(async () => {
      answer(null)
    })
    await settle()
    expect(
      screen.getByRole<HTMLButtonElement>('button', { name: 'Download' }).disabled,
      'the file stayed blocked after the dialog was answered with no place',
    ).toBe(false)
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))
    await settle()
    expect(chooses.length, 'a cancelled dialog left the file undownloadable').toBe(2)
    await act(async () => {
      answer('place-1')
    })
    await settle()
    expect(held.length, 'no save was started for the file').toBe(1)
  })

  it('a download that failed while the player was closed is shown on reopening', async () => {
    const { shell, held, client } = downloadHarness()
    render(<Harness shell={shell} client={client} />)
    await settle()
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))
    await settle()
    fireEvent.click(screen.getByRole('button', { name: 'Close player' }))
    act(() => {
      held[0]!.failed('The download broke off.')
    })
    // The failure happened with no player open: it waits in the store for the next one to show.
    fireEvent.click(screen.getByRole('button', { name: 'Open player' }))
    await settle()
    expect(
      screen.getByRole('alert').textContent,
      'the failure that happened while closed was not shown',
    ).toBe('The download broke off.')
    // Dismissing it takes the record down for good.
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }))
    expect(screen.queryByRole('alert'), 'dismissing left the alert up').toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Close player' }))
    fireEvent.click(screen.getByRole('button', { name: 'Open player' }))
    await settle()
    expect(screen.queryByRole('alert'), 'the dismissed failure came back').toBeNull()
    expect(
      screen.getByRole<HTMLButtonElement>('button', { name: 'Download' }).disabled,
      'the file stayed blocked after its failure was dismissed',
    ).toBe(false)
  })

  it('managed media source attaches by srcObject', async () => {
    // With `managed: true`, the source is attached by `srcObject`, `disableRemotePlayback` is
    // set, and no object URL is made. With `managed: false`, the source is an object URL.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/api/v1/media/', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: null,
        audioMime: null,
        mimeFor: () => null,
      },
      fakeDeps(source, recorder, true),
    )
    source.open()
    await settle()

    expect(
      (video.srcObject as unknown) === source,
      'a managed source is not attached by srcObject',
    ).toBe(true)
    expect(video.disableRemotePlayback === true, 'a managed source did not disable remote playback').toBe(true)
    expect(video.src === '', 'a managed source made an object URL').toBe(true)
    expect(createObjectUrlCalls, 'a managed source made an object URL').toBe(0)
    engine.destroy()
    document.body.removeChild(video)

    // The plain source, for contrast: an object URL, no `srcObject`.
    const source2 = new FakeMediaSource()
    const recorder2 = fakeFetch()
    recorder2.answer('/api/v1/media/', { startMs: 0, body: () => new FakeBody() })
    const video2 = fakeVideo()
    document.body.appendChild(video2)
    const engine2 = createEngine(
      video2,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: null,
        audioMime: null,
        mimeFor: () => null,
      },
      fakeDeps(source2, recorder2, false),
    )
    source2.open()
    await settle()
    expect(video2.src.startsWith('blob:'), 'a plain source is not attached by an object URL').toBe(true)
    // jsdom's `srcObject` is `undefined` rather than `null` when nothing is attached, so the check
    // is that it is not the source.
    expect(
      (video2.srcObject as unknown) !== source2,
      'a plain source was attached by srcObject',
    ).toBe(true)
    expect(createObjectUrlCalls === 1, 'a plain source did not make an object URL').toBe(true)
    engine2.destroy()
    document.body.removeChild(video2)
  })

  it('duration and end of stream', async () => {
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    const videoBody = new FakeBody()
    const audioBody = new FakeBody()
    recorder.answer('/tracks/1/stream', { startMs: 0, body: () => videoBody })
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => audioBody })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()

    // The duration is the probe's, mapped: the remuxed tracks are shifted forward by the offset,
    // so 4000 ms of source time is 5 s of media time (the offset's 1 s of room at the front, then
    // the 4 s of content).
    expect(source.duration === 5, 'the source did not take the probe duration').toBe(true)

    // Feed the two bodies enough that the buffers reach the end, then end them: the source is
    // told once. The playhead stays at the start: the end is measured on the range each body
    // fed, not on where the playhead happens to be.
    for (let i = 0; i < 40; i += 1) {
      videoBody.push(new Uint8Array([1]))
      audioBody.push(new Uint8Array([1]))
      await settle()
    }
    videoBody.end()
    audioBody.end()
    await settle()
    expect(
      source.endOfStreamCalls.length === 1,
      `endOfStream was called ${source.endOfStreamCalls.length} times`,
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('start header moves the playhead', async () => {
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    const videoBody = new FakeBody()
    recorder.answer('/tracks/1/stream', { startMs: 2000, body: () => videoBody })
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()

    // The server's `X-Fbtt-Start-Ms: 2000` is where the playhead lands: the remuxed tracks are
    // shifted forward by the 1000 ms offset, so 2000 ms of source time is 3 s of media time.
    expect(video.currentTime === 3, `the playhead did not move to the start header (got ${video.currentTime})`).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('a stream that ends early shows Waiting for data and retries', async () => {
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    const firstBody = new FakeBody()
    // The first body answers, then ends after its init segment: one chunk, then done.
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => firstBody }))
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()
    // The init segment lands, then the body ends.
    firstBody.push(new Uint8Array([1, 2, 3]))
    firstBody.end()
    await settle()

    // The engine is waiting, and it will be asked again in a second.
    expect(engine.state(), 'an early end did not move the engine to waiting').toBe('waiting')
    const before = recorder.callsFor('/tracks/1/stream').length
    // No fetch before the first retry: ~900 ms is just under the one-second delay, so the
    // engine is still waiting on its timer.
    await new Promise((r) => setTimeout(r, 900))
    await settle()
    expect(
      recorder.callsFor('/tracks/1/stream').length === before,
      'the engine fetched before the first retry',
    ).toBe(true)
    // The first retry is one second out: the cadence is one, two, four, then five each.
    await new Promise((r) => setTimeout(r, 300))
    await settle()
    let after = recorder.callsFor('/tracks/1/stream').length
    expect(after - before === 1, 'the early end was not retried after a second').toBe(true)
    // The retry goes from the end of what the buffer has, not from the start. The buffer has
    // one media second, and with the 1000 ms offset that is source time 0: the offset's room
    // at the front has no source time, so the retry asks for the start of the file.
    const retry = recorder.callsFor('/tracks/1/stream')[after - 1]
    expect(retry.url.includes('start_ms=0'), `the retry did not start at the buffered end (${retry.url})`).toBe(true)

    // The first retry's body ends the same way, and the count persists, so the second retry
    // is two seconds out, not one.
    const firstRetryBody = recorder.callsFor('/tracks/1/stream')[after - 1].body
    firstRetryBody?.end()
    await settle()
    const beforeSecond = recorder.callsFor('/tracks/1/stream').length
    // No fetch before the second retry: ~1.9 s is just under the two-second delay.
    await new Promise((r) => setTimeout(r, 1_900))
    await settle()
    expect(
      recorder.callsFor('/tracks/1/stream').length === beforeSecond,
      'the engine fetched before the second retry',
    ).toBe(true)
    await new Promise((r) => setTimeout(r, 300))
    await settle()
    after = recorder.callsFor('/tracks/1/stream').length
    expect(after - beforeSecond === 1, 'the second retry was not two seconds out').toBe(true)

    // The second retry's first append lands: the data is arriving, and the state is the
    // engine's own, and the append is what the next `waiting` to `playing` turn would come from.
    const retryBody = recorder.callsFor('/tracks/1/stream')[after - 1].body
    retryBody?.push(new Uint8Array([9]))
    await settle()
    expect(engine.state(), 'the engine kept running after the retry appended').toBe('playing')

    engine.destroy()
    document.body.removeChild(video)
  })

  it('keyboard', async () => {
    const recorder = fakeFetch()
    // The Player's engine reads `window.fetch` (it is given no deps), so the test's fake fetch is
    // put on `window` for the duration of the test: the engine's audio-switch fetch lands in the
    // recorder the test reads back.
    vi.stubGlobal('fetch', recorder.fetch)
    const { client } = probeClient()
    let closeCalls = 0
    const { container } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => { closeCalls += 1 }} />,
    )
    await settle()

    const dialog = container.querySelector('dialog') as HTMLDialogElement
    const video = container.querySelector('video') as HTMLVideoElement
    // jsdom's `play` and `pause` do not move the `paused` flag, so the test drives them the way a
    // browser does.
    makeVideoPlayable(video)

    // Space toggles the play state.
    expect(video.paused, 'the video was not paused at the start').toBe(true)
    fireEvent.keyDown(dialog, { key: ' ' })
    await settle()
    expect(video.paused === false, 'Space did not play').toBe(true)
    fireEvent.keyDown(dialog, { key: ' ' })
    await settle()
    expect(video.paused === true, 'Space did not pause').toBe(true)

    // `a` takes the next playable audio: the engine asks for its stream, with the other track id.
    const audioCallsBefore = recorder.callsFor('/tracks/3/stream').length
    fireEvent.keyDown(dialog, { key: 'a' })
    await settle()
    const audioCallsAfter = recorder.callsFor('/tracks/3/stream').length
    expect(
      audioCallsAfter - audioCallsBefore === 1,
      '`a` did not ask for the next audio track',
    ).toBe(true)

    // Escape closes: the dialog's `cancel` is answered as `onClose`, and the prevention is what
    // keeps the element from closing itself under the state. The test drives the `cancel` the
    // browser fires on Escape and reads that the handler reached, prevented it, and closed.
    const cancel = new Event('cancel', { bubbles: true, cancelable: true })
    dialog.dispatchEvent(cancel)
    expect(
      cancel.defaultPrevented,
      'Escape did not reach the dialog close handler and prevent the element closing itself',
    ).toBe(true)
    expect(closeCalls === 1, 'Escape did not close through onClose').toBe(true)
  })

  it("every handler's key is in the list: player", async () => {
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    const { client } = probeClient()
    const { container } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const dialog = container.querySelector('dialog') as HTMLDialogElement
    const video = container.querySelector('video') as HTMLVideoElement
    makeVideoPlayable(video)
    makeVideoSeekable(video)
    // Fullscreen is asked of the frame the dialog wraps, never of the dialog itself.
    const frame = container.querySelector('[data-player-frame]') as HTMLElement
    let fullscreenCalls = 0
    Object.defineProperty(frame, 'requestFullscreen', {
      value: () => {
        fullscreenCalls += 1
        return Promise.resolve()
      },
      configurable: true,
    })
    const press = async (key: string): Promise<boolean> => {
      const left = fireEvent.keyDown(dialog, { key })
      await settle()
      return left === false
    }
    const openSubtitles = async (): Promise<string> => {
      fireEvent.click(screen.getByRole('button', { name: 'Subtitles' }))
      await settle()
      const chosen = screen
        .getByRole('listbox', { name: 'Subtitles' })
        .querySelector('[role="option"][aria-selected="true"]')
      const text = chosen?.textContent ?? ''
      fireEvent.keyDown(screen.getByRole('listbox', { name: 'Subtitles' }), { key: 'Escape' })
      await settle()
      return text
    }
    // Each action's effect, read back from the element or the engine. The first line of each case
    // puts the state where the key's effect is visible and in one direction only.
    const cases: Record<string, (key: string) => Promise<void>> = {
      'Play or pause': async (key) => {
        video.pause()
        await press(key)
        expect(video.paused, `${JSON.stringify(key)} did not play`).toBe(false)
        await press(key)
        expect(video.paused, `${JSON.stringify(key)} did not pause`).toBe(true)
      },
      'Seek back': async (key) => {
        video.currentTime = 3
        await press(key)
        expect(video.currentTime < 3, `${JSON.stringify(key)} did not seek back`).toBe(true)
      },
      'Seek forward': async (key) => {
        video.currentTime = 3
        await press(key)
        expect(video.currentTime > 3, `${JSON.stringify(key)} did not seek forward`).toBe(true)
      },
      'Volume up': async (key) => {
        video.volume = 0.5
        await press(key)
        expect(video.volume > 0.5, `${JSON.stringify(key)} did not raise the volume`).toBe(true)
      },
      'Volume down': async (key) => {
        video.volume = 0.5
        await press(key)
        expect(video.volume < 0.5, `${JSON.stringify(key)} did not lower the volume`).toBe(true)
      },
      'Full screen': async (key) => {
        const before = fullscreenCalls
        await press(key)
        expect(fullscreenCalls - before === 1, `${JSON.stringify(key)} did not ask for full screen`).toBe(true)
      },
      'Mute or unmute': async (key) => {
        video.muted = false
        await press(key)
        expect(video.muted, `${JSON.stringify(key)} did not mute`).toBe(true)
        await press(key)
        expect(video.muted, `${JSON.stringify(key)} did not unmute`).toBe(false)
      },
      'Next audio track': async (key) => {
        const before = recorder.callsFor('/tracks/3/stream').length
        await press(key)
        expect(
          recorder.callsFor('/tracks/3/stream').length - before === 1,
          `${JSON.stringify(key)} did not switch the audio`,
        ).toBe(true)
      },
      'Next subtitle track': async (key) => {
        const before = await openSubtitles()
        await press(key)
        const after = await openSubtitles()
        expect(after !== before, `${JSON.stringify(key)} did not move the subtitle choice (${before})`).toBe(true)
      },
    }
    const covered = new Set<string>()
    for (const binding of KEY_BINDINGS.filter((entry) => entry.where === 'Player')) {
      const run = cases[binding.action]
      expect(run !== undefined, `no effect check for ${binding.action}`).toBe(true)
      for (const key of binding.keys) await (run as (key: string) => Promise<void>)(key)
      covered.add(binding.action)
    }
    expect(covered.size === Object.keys(cases).length, 'a case has no binding in the list').toBe(true)
    // A key the list does not give the player is left alone.
    expect(fireEvent.keyDown(dialog, { key: 'q' }), 'the player took a key that is not in the list').toBe(true)
  })

  it("every handler's key is in the list: menus", async () => {
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    const { client } = probeClient()
    render(<Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />)
    await settle()
    const button = screen.getByRole('button', { name: 'Subtitles' })
    const options = (): HTMLElement[] =>
      Array.from(screen.getByRole('listbox', { name: 'Subtitles' }).querySelectorAll<HTMLElement>('[role="option"]:not([disabled])'))
    const isOpen = (): boolean => button.getAttribute('aria-expanded') === 'true'
    const press = async (target: HTMLElement, key: string): Promise<void> => {
      fireEvent.keyDown(target, { key })
      await settle()
    }
    const open = async (): Promise<void> => {
      fireEvent.click(button)
      await settle()
    }
    const closeIt = async (): Promise<void> => {
      if (isOpen()) await press(document.activeElement as HTMLElement, 'Escape')
    }
    const cases: Record<string, (key: string) => Promise<void>> = {
      'Open the menu': async (key) => {
        button.focus()
        await press(button, key)
        expect(isOpen(), `${JSON.stringify(key)} did not open the menu`).toBe(true)
        await closeIt()
      },
      'Close the menu': async (key) => {
        await open()
        await press(document.activeElement as HTMLElement, key)
        expect(isOpen(), `${JSON.stringify(key)} did not close the menu`).toBe(false)
      },
      'Next option': async (key) => {
        await open()
        const items = options()
        items[0]?.focus()
        await press(items[0] as HTMLElement, key)
        expect(document.activeElement === items[1], `${JSON.stringify(key)} did not move to the next option`).toBe(true)
        await closeIt()
      },
      'Previous option': async (key) => {
        await open()
        const items = options()
        items[1]?.focus()
        await press(items[1] as HTMLElement, key)
        expect(document.activeElement === items[0], `${JSON.stringify(key)} did not move to the previous option`).toBe(true)
        await closeIt()
      },
      'First option': async (key) => {
        await open()
        const items = options()
        items[1]?.focus()
        await press(items[1] as HTMLElement, key)
        expect(document.activeElement === items[0], `${JSON.stringify(key)} did not move to the first option`).toBe(true)
        await closeIt()
      },
      'Last option': async (key) => {
        await open()
        const items = options()
        items[0]?.focus()
        await press(items[0] as HTMLElement, key)
        expect(
          document.activeElement === items[items.length - 1],
          `${JSON.stringify(key)} did not move to the last option`,
        ).toBe(true)
        await closeIt()
      },
      'Choose the focused option': async (key) => {
        await open()
        const items = options()
        const wanted = items[1] as HTMLElement
        wanted.focus()
        await press(wanted, key)
        expect(isOpen(), `${JSON.stringify(key)} did not close the menu after choosing`).toBe(false)
        await open()
        expect(
          options().findIndex((item) => item.getAttribute('aria-selected') === 'true') === 1,
          `${JSON.stringify(key)} did not choose the focused option`,
        ).toBe(true)
        // Back to Off for the next key.
        const off = options()[0] as HTMLElement
        off.focus()
        await press(off, 'Enter')
      },
    }
    const listed = KEY_BINDINGS.filter((entry) => entry.where === 'Menus')
    expect(listed.length === Object.keys(cases).length, 'a case has no binding in the list').toBe(true)
    for (const binding of listed) {
      const run = cases[binding.action]
      expect(run !== undefined, `no effect check for ${binding.action}`).toBe(true)
      for (const key of binding.keys) await (run as (key: string) => Promise<void>)(key)
    }
  })

  it('closing the audio menu keeps the subtitle menu open', async () => {
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    const { client } = probeClient()
    const { container } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const dialog = container.querySelector('dialog') as HTMLElement
    // The menu buttons are labelled by their content, not by an `aria-label`.
    const buttons = Array.from(dialog.querySelectorAll('button'))
    const audioButton = buttons.find((b) => b.textContent === 'Audio') as HTMLButtonElement
    const subtitleButton = buttons.find((b) => b.textContent === 'Subtitles') as HTMLButtonElement
    expect(audioButton !== undefined, 'the audio menu was not found').toBe(true)
    expect(subtitleButton !== undefined, 'the subtitle menu was not found').toBe(true)

    const video = dialog.querySelector('video') as HTMLVideoElement
    // Open the audio menu, then the subtitle menu: the focus moves into the subtitle choices, and
    // the audio menu closes as the focus leaves it. Each menu keeps its own flag, so the audio
    // menu's close, reported after the subtitle menu's open, must not clear the subtitle menu's.
    fireEvent.click(audioButton)
    await settle()
    expect(audioButton.getAttribute('aria-expanded'), 'the audio menu was not open').toBe('true')
    fireEvent.click(subtitleButton)
    await settle()
    expect(
      audioButton.getAttribute('aria-expanded') === 'false',
      'the audio menu stayed open when the focus moved into the subtitle menu',
    ).toBe(true)
    expect(
      subtitleButton.getAttribute('aria-expanded') === 'true',
      'the subtitle menu was not open',
    ).toBe(true)
    // The player's keys stay off while the subtitle menu is open: `m` does not mute.
    fireEvent.keyDown(dialog, { key: 'm' })
    await settle()
    expect(
      video.muted,
      'closing the audio menu cleared the subtitle menu too: the menus share one flag',
    ).toBe(false)
  })

  it('a seek restarts once', async () => {
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    // The first fetch answers at 0; the restart answers at 1500, above the 1000 the seek
    // requested, so the engine moves the playhead to toMedia(1500) = 2.5 and the self-seek
    // guard must ignore the `seeking` that write fires.
    let callCount = 0
    recorder.answer('/tracks/1/stream', () => {
      callCount += 1
      return { startMs: callCount === 1 ? 0 : 1500, body: () => new FakeBody() }
    })
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()
    // The start has landed, and the playhead is at the body's start.
    const callsAtStart = recorder.callsFor('/tracks/1/stream').length
    expect(callsAtStart, 'the start was not asked for').toBe(1)
    // One chunk lands, and the buffer covers the start.
    const startBody = recorder.callsFor('/tracks/1/stream')[0]?.body
    startBody?.push(new Uint8Array([1]))
    await settle()

    // A seek the buffer does not cover restarts the streams once. The element's `seeking` fires
    // (the fake fires it on the `currentTime` write), and the engine restarts. The restart
    // answers at 1500, above the 1000 requested, so the engine moves the playhead to 2.5 and
    // that move fires another `seeking` - the one the guard must ignore, not answer with a
    // second restart.
    video.currentTime = 2
    await settle()
    const callsAfterSeek = recorder.callsFor('/tracks/1/stream').length
    expect(
      callsAfterSeek - callsAtStart === 1,
      `a seek restarted the stream more than once (${callsAfterSeek - callsAtStart})`,
    ).toBe(true)
    // The playhead landed where the body began: toMedia(1500, 1000) = 2.5.
    expect(
      Math.abs(video.currentTime - 2.5) < 1e-3,
      `the playhead did not land at the body's start (got ${video.currentTime})`,
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('an aborted stream does not touch the new one', async () => {
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    // Each fetch of the video track gets a fresh body that holds: the test can abort one fetch
    // and read that the old read loop did not run as the new one's.
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()
    // A chunk lands, then a seek aborts the in-flight fetch and starts a new one. The old read
    // loop, which was waiting on the aborted body, must not say the file ended or touch the new
    // stream's reader.
    const firstBody = recorder.callsFor('/tracks/1/stream')[0]?.body
    firstBody?.push(new Uint8Array([1]))
    await settle()
    // Fake time from before the seek: any retry the old loop schedules when it wakes is on the
    // fake clock, and the advance below runs it.
    vi.useFakeTimers()
    try {
      video.currentTime = 2
      await vi.advanceTimersByTimeAsync(10)
      const callsAfterSeek = recorder.callsFor('/tracks/1/stream').length
      expect(callsAfterSeek, 'the seek did not restart the stream').toBe(2)
      // The new body feeds a chunk: the data is arriving, and the engine goes back to playing.
      const newBody = recorder.callsFor('/tracks/1/stream').at(-1)?.body
      newBody?.push(new Uint8Array([1]))
      await vi.advanceTimersByTimeAsync(10)
      // Past the retry cadence (one, two, four seconds): the old loop must not have said the
      // file stopped and scheduled a retry, at any of its delays.
      await vi.advanceTimersByTimeAsync(8_000)
      expect(engine.state(), 'the old loop said the file stopped').toBe('playing')
      expect(
        recorder.callsFor('/tracks/1/stream').length - callsAfterSeek === 0,
        'the old loop scheduled a retry fetch',
      ).toBe(true)
    } finally {
      vi.useRealTimers()
    }
    expect(source.endOfStreamCalls.length, 'an abort ended the stream').toBe(0)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('the default fetch is called on the window', async () => {
    // The engine's default deps take `window.fetch` itself. The browser's `fetch` refuses a call
    // it is not invoked as `window.fetch` (an `Illegal invocation`), so the recorder below stands
    // in for `window.fetch` the way the browser is strict: it throws when its `this` is not the
    // `window`. The engine makes no deps at all - the default path - and the stream request must
    // still get out, and the state must not sit in the `waiting` the unbound call would have left.
    const source = new FakeMediaSource()
    const calls: string[] = []
    // The recorder answers like the rest of the fakes: a 200 with the stream's start header and
    // a fresh body for each call, the way the rest of the fakes build one. It is strict where
    // the browser is strict: it throws when its `this` is not the `window`, which is what an
    // unbound `window.fetch` call gets.
    const strictWindowFetch = function (this: unknown, input: RequestInfo | URL): Promise<unknown> {
      if (this !== window) throw new TypeError('Illegal invocation')
      calls.push(typeof input === 'string' ? input : input instanceof URL ? input.href : input.url)
      const body = new FakeBody()
      const headers = new Headers({ 'x-fbtt-start-ms': '0' })
      const reader = body.getReader()
      const response = {
        ok: true,
        status: 200,
        headers,
        body: { getReader: () => reader },
      }
      return Promise.resolve(response)
    } as unknown as typeof fetch
    const originalFetch = window.fetch
    window.fetch = strictWindowFetch
    try {
      const video = fakeVideo()
      document.body.appendChild(video)
      const engine = createEngine(
        video,
        { id: 'a', file: 0 },
        {
          offsetMs: 1000,
          durationMs: 4000,
          video: PROBE.tracks[0] as MediaTrack,
          videoMime: 'video/mp4; codecs="avc1.64000A"',
          audio: null,
          audioMime: null,
          mimeFor: () => null,
        },
        // No `fetch` in the deps: the default path, which reads `window.fetch`. The `MediaSource`
        // and `managed` are given only to keep the fake source in reach; the `fetch` stays the
        // browser's.
        {
          MediaSource: fakeDeps(source, fakeFetch()).MediaSource,
          managed: false,
        },
      )
      source.open()
      await settle()
      await settle()
      // One more for the append's `updateend`: the engine reads the body's end after it has put
      // the chunk in, and that end is what settles the engine's state.
      await settle()
      expect(
        calls.some((url) => url.includes('/tracks/1/stream')),
        'the default path never asked for a stream (an unbound fetch throws instead)',
      ).toBe(true)
      // The data has landed, and a data-arrived state is the one the person sees: `loading`
      // before the first byte, `playing` with data, and never the `waiting` the unbound call
      // would have left.
      expect(
        engine.state() !== 'waiting',
        `the unbound fetch was taken for a network wait (state ${engine.state()})`,
      ).toBe(true)
      engine.destroy()
      document.body.removeChild(video)
    } finally {
      window.fetch = originalFetch
    }
  })

  it('opening the player starts playback', async () => {
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    // The stream the engine reads: one body, held open, so the test can feed data after it lands.
    const videoBody = new FakeBody()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => videoBody }))
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const { client } = probeClient()
    const { container } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const video = container.querySelector('video') as HTMLVideoElement
    // The element the test reads `play()` back from: the open asks it once, and the ask is
    // counted here.
    let playCalls = 0
    video.play = (): Promise<void> => {
      playCalls += 1
      return Promise.resolve()
    }

    // The first data arrives: the engine appends it, the element can play, and the open's one
    // play happens.
    videoBody.push(new Uint8Array([1]))
    await settle()
    video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(playCalls, 'the open did not start playback').toBe(1)

    // Later data does not ask again: the open plays once, not once per chunk.
    videoBody.push(new Uint8Array([2]))
    await settle()
    await settle()
    expect(playCalls, 'later data asked for playback again').toBe(1)

    // `canplay` on later data does not ask either: the element saying it can play is not the
    // open asking to play a second time.
    video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(playCalls, 'a later canplay asked for playback again').toBe(1)
  })

  it('a pause before the first data is kept', async () => {
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    const videoBody = new FakeBody()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => videoBody }))
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const { client } = probeClient()
    const { container } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const video = container.querySelector('video') as HTMLVideoElement
    let playCalls = 0
    video.play = (): Promise<void> => {
      playCalls += 1
      return Promise.resolve()
    }

    // The viewer pauses before any data arrives: that is their word for what they want, and it
    // must be kept.
    video.dispatchEvent(new Event('pause'))
    await settle()

    // Data arrives and the element can play: the autoplay must not override the viewer's pause.
    videoBody.push(new Uint8Array([1]))
    await settle()
    video.dispatchEvent(new Event('canplay'))
    await settle()
    await settle()
    expect(playCalls, 'the autoplay overrode the viewer\'s pause').toBe(0)
  })

  it('a refused autoplay leaves the player paused', async () => {
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    const videoBody = new FakeBody()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => videoBody }))
    recorder.answer('/tracks/2/stream', { status: 500 })
    const { client } = probeClient()
    const { container } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const video = container.querySelector('video') as HTMLVideoElement
    // The browser refuses the autoplay: `play()` rejects, the way an autoplay policy does.
    video.play = (): Promise<void> => Promise.reject(new Error('NotAllowedError'))

    // Data arrives and the element can play: the autoplay is refused.
    videoBody.push(new Uint8Array([1]))
    await settle()
    video.dispatchEvent(new Event('canplay'))
    await settle()
    await settle()
    // The refusal is not an error: the Play control shows, so the person can play when they
    // choose. The autoplay's own error state is not one a person sees (the element's `play`
    // promise is caught), so no unhandled rejection leaks into the test either.
    expect(
      video.paused === true,
      'a refused autoplay did not leave the player paused',
    ).toBe(true)
    expect(
      screen.queryByRole('button', { name: 'Play' }) !== null,
      'the Play control did not show after a refused autoplay',
    ).toBe(true)
  })

  it('reading pauses at the gate', async () => {
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    const videoBody = new FakeBody()
    recorder.answer('/tracks/1/stream', { startMs: 0, body: () => videoBody })
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()
    // Feed the buffer a long way ahead of the playhead: past the gate's stop line, the read must
    // stop rather than keep asking for chunks it has already buffered a minute of. The buffer is
    // one media second per chunk, so 130 chunks is 130 seconds ahead. Each settle lets the
    // append's `updateend` land the way a browser's does: a macrotask, not a microtask.
    for (let i = 0; i < 130; i += 1) {
      videoBody.push(new Uint8Array([1]))
      await settle()
    }
    // The read is stopped: the body has chunks held, and the buffer is far ahead of the playhead.
    const bufferAhead = (source.activeSourceBuffers[0]?.buffered.end(0) ?? 0) - video.currentTime
    expect(bufferAhead >= 120, 'the buffer is not far ahead of the playhead').toBe(true)
    // One more chunk is held, not appended: the gate said stop, and the read waited for a
    // `timeupdate` to lift it.
    const appendsBeforeGate = source.activeSourceBuffers[0]?.log.appends.length ?? 0
    videoBody.push(new Uint8Array([1]))
    await settle()
    const appendsAfterGate = source.activeSourceBuffers[0]?.log.appends.length ?? 0
    expect(
      appendsAfterGate === appendsBeforeGate,
      'the gate did not stop the read: a chunk was appended past the stop line',
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('quota evicts and retries the same chunk in order', async () => {
    // The engine drives the quota path: a buffer that throws QuotaExceededError on the second
    // append, the engine evicts the ranges behind the playhead, and retries the same chunk (A)
    // before the next one (B). The appended sequence is A, A, B - the retried A is before B.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    const videoBody = new FakeBody()
    recorder.answer('/tracks/1/stream', { startMs: 0, body: () => videoBody })
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 120_000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()
    const buffer = source.activeSourceBuffers[0]
    expect(buffer !== undefined, 'the video buffer was not made').toBe(true)
    // Feed chunks so the buffer runs to media 100: the playhead at 70 sits inside it, and the
    // 60 seconds behind it (media 0 to 10) lie past the eviction's keep line.
    for (let i = 0; i < 100; i += 1) {
      videoBody.push(new Uint8Array([1]))
      await settle()
    }
    // Move the playhead to media 70: the range [0, 10] lies 60 seconds behind, past the keep
    // line, so the eviction has something to cut, and the playhead stays inside the buffer.
    video.currentTime = 70
    await settle()
    // The next chunk (A) will hit the quota: the buffer is full, and the next two appends are
    // refused, the way a buffer that cannot make room for a chunk refuses it a second time,
    // even after the eviction has cut what it can.
    buffer.makeNextAppendThrowQuota(2)
    videoBody.push(new Uint8Array([1]))
    await settle()
    // The refused A is not appended, and the eviction cut the ranges behind the playhead.
    expect(buffer.log.appends.length === 100, 'the refused chunk was appended').toBe(true)
    expect(buffer.log.removes.length > 0, 'the eviction did not remove any range').toBe(true)
    expect(buffer.log.quotas === 2, 'the eviction did not make room for the chunk').toBe(true)
    // B follows in the body, and it does not land: the held A is not appended before the read
    // is woken, so B is not reordered ahead of the retried A. B is a different size than A, so
    // the order of the appends is readable back from the log.
    videoBody.push(new Uint8Array([1, 2]))
    await settle()
    expect(buffer.log.appends.length === 100, 'the chunk after the held one was appended first').toBe(true)
    // The playhead advances a second (a `timeupdate`, not a seek: 71 is still inside the
    // buffer), and the read is woken: the held A goes in, before B, the way a browser's
    // buffer makes room as the playhead moves.
    video.currentTime = 71
    video.dispatchEvent(new Event('timeupdate'))
    await settle()
    // The held A (1 byte) went in before B (2 bytes): the order of the appends is the order
    // the decoder wants it in, and the retried A is not reordered behind the data that follows.
    expect(buffer.log.appends.length === 102, 'the held chunk and the one after it were not both appended').toBe(true)
    expect(buffer.log.appends[100]?.byteLength === 1, 'the retried A did not go in before B').toBe(true)
    expect(buffer.log.appends[101]?.byteLength === 2, 'the chunk after the held one did not go in after A').toBe(true)
    // The state is not an error: the chunk that did not fit is not dropped, and the engine is
    // not in the permanent `error` state.
    expect(
      engine.state() !== 'error',
      'a quota error became a permanent error',
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('a busy server is a retry, not an error', async () => {
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    // The server is busy: a 503 with `Retry-After: 3`, the exact shape Task 6's routes give.
    // Three seconds is longer than the first retry's one, so the header is what sets the wait.
    recorder.answer('/tracks/1/stream', () => ({ status: 503, headers: { 'Retry-After': '3' } }))
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()
    // A 503 is a wait, not an error: the engine is waiting, and it is not the permanent `error`.
    expect(engine.state(), 'a 503 was treated as a permanent error').toBe('waiting')
    expect(engine.state() === 'error', 'a 503 became an error').toBe(false)
    // No refetch before the Retry-After: the 503's `Retry-After: 3` is the minimum delay, and
    // ~2.9 s is just under it, so the engine is still waiting.
    const before = recorder.callsFor('/tracks/1/stream').length
    expect(before, 'the initial fetch did not happen').toBe(1)
    await new Promise((r) => setTimeout(r, 2_850))
    await settle()
    expect(
      recorder.callsFor('/tracks/1/stream').length === before,
      'the engine refetched before the Retry-After',
    ).toBe(true)
    // The refetch is at 3000 ms: the Retry-After's three seconds, the minimum delay.
    await new Promise((r) => setTimeout(r, 400))
    await settle()
    const after = recorder.callsFor('/tracks/1/stream').length
    expect(
      after - before === 1,
      `the engine did not refetch after the Retry-After (${after - before})`,
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('changing audio reuses the buffer', async () => {
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', { startMs: 0, body: () => new FakeBody() })
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    recorder.answer('/tracks/3/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: (track: MediaTrack): string | null => {
          for (const codec of track.mime_codecs) {
            const mime = `audio/mp4; codecs="${codec}"`
            if (/mp4a|opus/.test(mime)) return mime
          }
          return null
        },
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()
    const buffersAtStart = source.activeSourceBuffers.length
    const audioBuffer = source.activeSourceBuffers[1]
    // The start is all microtasks (the open, the two fetches), so the audio body is out after
    // one settle; each chunk lands in one `updateend`, a macrotask a settle covers.
    const body = recorder.callsFor('/tracks/2/stream')[0]?.body
    expect(body !== undefined && body !== null, 'the audio stream was not fetched').toBe(true)
    // Two chunks: the audio buffer runs to media 2, and the playhead at 1 is inside it, so the
    // switch has data ahead of the playhead to remove and a point the new track fetches from.
    body?.push(new Uint8Array([1]))
    await settle()
    body?.push(new Uint8Array([1]))
    await settle()
    expect(audioBuffer.ranges, 'the two audio chunks did not land before the switch').toEqual([[0, 2]])
    // Switch the audio: the engine reuses the audio buffer with `changeType`, not a new one.
    const opsBefore = audioBuffer.log.ops.length
    engine.setAudio(PROBE.tracks[2] as MediaTrack)
    // The abort, the remove, the `changeType` and the fetch: two `updateend`s, and a settle
    // more than that for margin.
    await settle()
    await settle()
    await settle()
    expect(
      source.activeSourceBuffers.length === buffersAtStart,
      'changing audio added a second source buffer',
    ).toBe(true)
    expect(
      audioBuffer !== undefined && audioBuffer.log.changeTypes.length === 1,
      'changing audio did not change the buffer type',
    ).toBe(true)
    // The buffer is aborted first, then cut, then re-typed: one ordered log of all three calls,
    // so an abort that comes late (or only from somewhere else) is read back as out of order.
    expect(
      audioBuffer.log.ops.slice(opsBefore, opsBefore + 3),
      'changing audio did not abort, then remove, then changeType the buffer',
    ).toEqual(['abort', 'remove', 'changeType'])
    // The old audio ranges were removed from the playhead to the end.
    expect(
      audioBuffer !== undefined && audioBuffer.log.removes.length >= 1,
      'changing audio did not remove the old audio ranges',
    ).toBe(true)
    // The new track is fetched at toSource(currentTime), through the switch's own
    // `beginStream`: one call for track 3, with a `start_ms` the engine asks for.
    expect(
      recorder.callsFor('/tracks/3/stream').length === 1,
      'changing audio did not ask for the new track',
    ).toBe(true)
    const newAudioCall = recorder.callsFor('/tracks/3/stream')[0]
    // The new track is fetched exactly at `toSource(currentTime)`: the point the playhead is
    // at, mapped into source time, is where the new track's data begins.
    const expectedStartMs = toSource(video.currentTime, 1000)
    expect(
      newAudioCall !== undefined &&
        newAudioCall.url.includes(`start_ms=${expectedStartMs}`),
      `the new audio track was not asked for at toSource(currentTime) (got ${newAudioCall?.url}, wanted start_ms=${expectedStartMs})`,
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('the remembered position survives the open', async () => {
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', { startMs: 0, body: () => new FakeBody() })
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    // The remembered position, in source milliseconds, is where the engine will start.
    const rememberedMs = 3000
    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    // The player asks to start at the remembered position before the source opens.
    engine.seek(rememberedMs)
    source.open()
    await settle()
    // The engine started there: the first fetch is at the remembered point, not at 0.
    const firstCall = recorder.callsFor('/tracks/1/stream')[0]
    expect(
      firstCall !== undefined && firstCall.url.includes(`start_ms=${rememberedMs}`),
      `the engine did not start at the remembered position (${firstCall?.url})`,
    ).toBe(true)
    // The playhead is at the remembered position: toMedia(3000, 1000) = 4.
    expect(
      Math.abs(video.currentTime - 4) < 1e-3,
      `the playhead did not land at the remembered position (got ${video.currentTime})`,
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('subtitles Off hides every track', async () => {
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    // The chosen subtitle has cues, so a `TextTrack` is made and shown.
    const { client } = probeClient(
      PROBE,
      [{ start_ms: 0, end_ms: 1000, text: 'hello' }],
    )
    const { container } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const video = container.querySelector('video') as HTMLVideoElement

    // Choose a subtitle: the first `c` takes the first track, and its cues make a `TextTrack`
    // that is shown.
    fireEvent.keyDown(container.querySelector('dialog') as HTMLElement, { key: 'c' })
    await settle()
    const showingBefore = Array.from(video.textTracks).filter((t) => t.mode === 'showing').length
    expect(showingBefore >= 1, 'the chosen subtitle was not showing').toBe(true)

    // Cycle to Off: the choices are Off, the text track, and the external file, so two more
    // `c` presses reach Off, and every track is disabled.
    for (let i = 0; i < 2; i += 1) {
      fireEvent.keyDown(container.querySelector('dialog') as HTMLElement, { key: 'c' })
      await settle()
    }
    const showingAfter = Array.from(video.textTracks).filter((t) => t.mode === 'showing').length
    expect(showingAfter === 0, 'Off left a subtitle track showing').toBe(true)
  })

  it('a chosen subtitle shows its cues', async () => {
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    // The chosen subtitle's window answers with two cues: the track the player makes for the key
    // must be the one shown, and the cues it is given must be on it. The fake `TextTrack` keeps
    // the browser's strictness: its `id` is a getter with no setter, so a player that writes it
    // is caught here the way a browser would catch it.
    const { client } = probeClient(
      PROBE,
      [
        { start_ms: 1000, end_ms: 2000, text: 'hello' },
        { start_ms: 2000, end_ms: 3000, text: 'world' },
      ],
    )
    const { container } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const video = container.querySelector('video') as HTMLVideoElement

    // Choose the first subtitle track: one `c` takes it, and its cues arrive from the window.
    fireEvent.keyDown(container.querySelector('dialog') as HTMLElement, { key: 'c' })
    await settle()
    const tracks = Array.from(video.textTracks)
    expect(tracks.length >= 1, 'the chosen subtitle made no track').toBe(true)
    const shown = tracks.filter((track) => track.mode === 'showing')
    expect(shown.length === 1, 'a chosen subtitle did not show its track').toBe(true)
    const shownCues = (shown[0] as unknown as { cues: unknown[] }).cues
    const texts = shownCues.map((cue) => (cue as { text: string }).text)
    expect(
      texts.includes('hello') && texts.includes('world'),
      `the chosen subtitle did not hold its cues (got ${JSON.stringify(texts)})`,
    ).toBe(true)
  })

  it('a subtitle language without a name is shown through displaySafe', async () => {
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    // A text track with no name and a hostile language: the label is the language, and
    // `displaySafe` is what turns `<img src=x onerror=alert(1)>` into inert text.
    const probe: MediaProbe = {
      ...PROBE,
      tracks: PROBE.tracks.map((t) =>
        t.id === 4
          ? { ...t, name: null, language: 'eng\u202e.png' }
          : t,
      ),
    }
    const { client } = probeClient(probe)
    render(<Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />)
    await settle()
    const subtitles = screen.getByRole('button', { name: 'Subtitles' })
    fireEvent.click(subtitles)
    await settle()
    const listbox = screen.getByRole('listbox', { name: 'Subtitles' })
    const subTexts = Array.from(listbox.querySelectorAll('[role="option"]')).map(
      (option) => option.textContent ?? '',
    )
    // The language's invisible bidi override is what `displaySafe` removes: a label still
    // carrying it was listed raw, without the safe pass.
    const hostile = subTexts.find((text) => text.includes('\u202e'))
    expect(
      hostile === undefined,
      `the hostile language was listed raw: the label skipped displaySafe (${JSON.stringify(subTexts)})`,
    ).toBe(true)
  })

  it('two subtitle tracks with the same label stay separate', async () => {
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    // Two text tracks, both with the language `eng` and no name: `trackLabel` falls back to the
    // language, so both `TextTrack`s are made with the label `eng`. The player keys the tracks
    // by their own key, so each keeps its own cues.
    const probe: MediaProbe = {
      ...PROBE,
      tracks: PROBE.tracks.map((t) =>
        t.id === 4 || t.id === 5
          ? { ...t, language: 'eng', text: true, codec: 'srt' }
          : t,
      ),
    }
    const { client } = probeClient(
      probe,
      [
        { start_ms: 0, end_ms: 1000, text: 'first' },
        { start_ms: 1000, end_ms: 2000, text: 'second' },
      ],
    )
    const { container } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const video = container.querySelector('video') as HTMLVideoElement
    const dialog = container.querySelector('dialog') as HTMLElement

    // The choices are Off, the two text tracks, and the external file, so one `c` takes the
    // first track and two more `c` presses take the second.
    fireEvent.keyDown(dialog, { key: 'c' })
    await settle()
    const tracksAfterFirst = Array.from(video.textTracks).length
    expect(tracksAfterFirst >= 1, 'the first track was not made').toBe(true)

    fireEvent.keyDown(dialog, { key: 'c' })
    await settle()
    fireEvent.keyDown(dialog, { key: 'c' })
    await settle()
    const tracks = Array.from(video.textTracks)
    expect(
      tracks.length >= 2,
      `the two tracks were merged into one (label lookup: ${tracks.map((t) => t.label).join(', ')})`,
    ).toBe(true)
    const byLabel = new Map<string, number>()
    for (const t of tracks) byLabel.set(t.label, (byLabel.get(t.label) ?? 0) + 1)
    expect(
      (byLabel.get('eng') ?? 0) >= 2,
      'two tracks are not kept under the same label',
    ).toBe(true)
  })

  it('a position is saved and restored', async () => {
    // The player saves the position in source seconds and restores it on reopen. Play to a
    // position, unmount, reopen the same file, and the restart fetch and the playhead are at
    // the saved position. The probe is a 120 s file so the position is above the 10 s minimum.
    const longProbe: MediaProbe = { ...PROBE, duration_ms: 120_000 }
    // Clear any position a previous run left: the test saves and restores its own.
    localStorage.removeItem('fbtt.position.a.0')
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    recorder.answer('/tracks/1/stream', { startMs: 0, body: () => new FakeBody() })
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const { client } = probeClient(longProbe)
    const { container, unmount } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const video = container.querySelector('video') as HTMLVideoElement
    // Play to a position: source 12000 ms, which is media 13 s. The position is 12 source
    // seconds, above the 10-second minimum `positions` requires.
    video.currentTime = 13
    // Unmount: the player's cleanup calls `save()`, which stores the position.
    unmount()
    // The position is in localStorage, in source seconds.
    const stored = localStorage.getItem('fbtt.position.a.0')
    expect(stored !== null, 'the position was not saved').toBe(true)
    const storedSeconds = Number(stored)
    // Source 12000 ms is 12 source seconds.
    expect(
      Math.abs(storedSeconds - 12) < 0.5,
      `the position was not saved in source seconds (got ${storedSeconds})`,
    ).toBe(true)
    // Reopen: the position is still in localStorage, and the engine starts the file. The
    // player re-reads the position when the source opens, and the restart fetch is at the
    // saved point.
    const recorder2 = fakeFetch()
    vi.stubGlobal('fetch', recorder2.fetch)
    recorder2.answer('/tracks/1/stream', { startMs: 0, body: () => new FakeBody() })
    recorder2.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const { client: client2 } = probeClient(longProbe)
    const { container: container2 } = render(
      <Player id="a" file={0} name="movie.mkv" client={client2} onClose={() => {} } />,
    )
    await settle()
    await settle()
    // The position is still in localStorage: the reopen did not clear it.
    expect(
      localStorage.getItem('fbtt.position.a.0') === '12',
      'the reopen cleared the stored position',
    ).toBe(true)
    // The engine started the file at the saved point: the reopen fetch is at source 12000 ms,
    // the position the player re-read from `localStorage`, and the playhead is at the matching
    // media time (12000 ms of source plus the 1000 ms offset is 13 s of media).
    const reopenUrl = recorder2.callsFor('/tracks/1/stream')[0]?.url ?? ''
    expect(
      reopenUrl.includes('start_ms=12000'),
      `the reopen did not fetch from the saved position (got ${reopenUrl})`,
    ).toBe(true)
    expect(
      Math.abs((container2.querySelector('video') as HTMLVideoElement).currentTime - 13) < 0.5,
      `the playhead is not at the saved position's media time`,
    ).toBe(true)
    // Clear the stored position.
    localStorage.removeItem('fbtt.position.a.0')
  })

  it('a finished file starts from the beginning', async () => {
    // A file the person watched to within 30 s of the end is done: its position is cleared,
    // and a reopen starts at the beginning, not where the person left off. The probe is a
    // 120 s file, so a position at 95 s is within the 30 s `FINISHED_WITHIN` and above the
    // 10 s minimum that would otherwise keep it.
    const probe: MediaProbe = { ...PROBE, duration_ms: 120_000 }
    localStorage.removeItem('fbtt.position.a.0')
    const recorder = fakeFetch()
    vi.stubGlobal('fetch', recorder.fetch)
    recorder.answer('/tracks/1/stream', { startMs: 0, body: () => new FakeBody() })
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const { client } = probeClient(probe)
    const { container, unmount } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {} } />,
    )
    await settle()
    const video = container.querySelector('video') as HTMLVideoElement
    // Play to 96 s of media: source 95000 ms (96 s of media minus the 1 s offset), which is 95
    // source seconds, within 30 s of the 120 s end.
    video.currentTime = 96
    unmount()
    // The position was within 30 s of the end, so it was cleared: nothing is stored.
    expect(
      localStorage.getItem('fbtt.position.a.0') === null,
      'a position within 30 s of the end was not cleared',
    ).toBe(true)
    // Reopen: the file starts from the beginning, not from the cleared position.
    const recorder2 = fakeFetch()
    vi.stubGlobal('fetch', recorder2.fetch)
    recorder2.answer('/tracks/1/stream', { startMs: 0, body: () => new FakeBody() })
    recorder2.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const { client: client2 } = probeClient(probe)
    render(<Player id="a" file={0} name="movie.mkv" client={client2} onClose={() => {} } />)
    await settle()
    await settle()
    // Exactly one reopen fetch, and it is from the start.
    const reopenCalls = recorder2.callsFor('/tracks/1/stream')
    expect(reopenCalls.length, 'the reopen did not fetch the video exactly once').toBe(1)
    const reopenUrl = reopenCalls[0]?.url ?? ''
    expect(
      reopenUrl.includes('start_ms=0'),
      `a finished file did not start from the beginning (got ${reopenUrl})`,
    ).toBe(true)
    localStorage.removeItem('fbtt.position.a.0')
  })

  it('a seek after the end restarts', async () => {
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    const videoBody = new FakeBody()
    const audioBody = new FakeBody()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => videoBody }))
    recorder.answer('/tracks/2/stream', () => ({ startMs: 0, body: () => audioBody }))
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()
    // Feed both bodies to the end: the source ends.
    for (let i = 0; i < 40; i += 1) {
      videoBody.push(new Uint8Array([1]))
      audioBody.push(new Uint8Array([1]))
      await settle()
    }
    videoBody.end()
    audioBody.end()
    await settle()
    expect(
      source.endOfStreamCalls.length === 1,
      'the source did not end',
    ).toBe(true)
    const callsAtEnd = recorder.callsFor('/tracks/1/stream').length
    // Seek into an evicted range: the ended state is cleared and the streams restart.
    video.currentTime = 2
    await settle()
    const callsAfterSeek = recorder.callsFor('/tracks/1/stream').length
    expect(
      callsAfterSeek - callsAtEnd === 1,
      `a seek after the end did not restart the stream (${callsAfterSeek - callsAtEnd})`,
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('seeking back far opens the read gate', async () => {
    // A buffer far ahead of the playhead, in a range the playhead does not sit in: with the
    // gate measuring the range the playhead sits in (0 when it sits in none), a `timeupdate`
    // that moves the playhead out of the far range lifts the read. Before the fix, "ahead" was
    // measured to the far end of all ranges, so the far range kept the gate shut even after
    // the playhead had left it, and the read stayed stopped.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    const videoBody = new FakeBody()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => videoBody }))
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()
    const buf = source.activeSourceBuffers[0]
    expect(buf !== undefined, 'no source buffer').toBe(true)
    // One chunk: the buffer is [0, 1], the playhead at 0, the gate open, the read running.
    videoBody.push(new Uint8Array([1]))
    await settle()
    // The buffer runs far ahead and the playhead sits in it: [0, 131], the playhead at media 1
    // (the element's start, `toMedia(0)`), 130 seconds ahead, past the gate's stop line. The
    // read is held at the gate.
    ;(buf as unknown as { _buffered: [number, number][] })._buffered = [[0, 131]]
    // The read already waiting takes this chunk (the gate answers before a read, not after),
    // and the gate, measured after it lands, says stop.
    videoBody.push(new Uint8Array([1]))
    await settle()
    // The next chunk is held: counted before the push, so the count can tell.
    const appendsAtGate = buf?.log.appends.length ?? 0
    videoBody.push(new Uint8Array([1]))
    await settle()
    expect(
      (buf?.log.appends.length ?? 0) === appendsAtGate,
      'the gate did not hold the read over a far-ahead range',
    ).toBe(true)
    // The playhead leaves the range into the gap behind it: the buffer is [2, 132], and the
    // playhead at media 1 sits in no range. The far end of everything buffered is still 131
    // ahead, but the range the playhead sits in is none, so the gate re-measures to 0 and lifts.
    ;(buf as unknown as { _buffered: [number, number][] })._buffered = [[2, 132]]
    videoBody.push(new Uint8Array([1]))
    const appendsBefore = buf?.log.appends.length ?? 0
    // The `timeupdate` is the element's word for the move, and it is what wakes the read: the
    // loop, blocked at the gate, re-measures on its next read and takes the held chunk.
    video.dispatchEvent(new Event('timeupdate'))
    for (let i = 0; i < 4; i += 1) {
      videoBody.push(new Uint8Array([1]))
      await settle()
    }
    const appendsAfter = buf?.log.appends.length ?? 0
    expect(
      appendsAfter > appendsBefore,
      'the gate stayed shut over a range the playhead does not sit in: the read did not resume',
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('a retry after seeking back fills the gap', async () => {
    // A buffer with a far range the body did not feed: when the body ends early, the retry goes
    // from the end of the range the body fed (or the body's own start, when that range is
    // gone), not from the far end of everything buffered, which would start past the gap and
    // never fill it.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    const firstBody = new FakeBody()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => firstBody }))
    recorder.answer('/tracks/2/stream', { startMs: 0, body: () => new FakeBody() })
    const video = fakeVideo()
    document.body.appendChild(video)

    const engine = createEngine(
      video,
      { id: 'a', file: 0 },
      {
        offsetMs: 1000,
        durationMs: 4000,
        video: PROBE.tracks[0] as MediaTrack,
        videoMime: 'video/mp4; codecs="avc1.64000A"',
        audio: PROBE.tracks[1] as MediaTrack,
        audioMime: 'audio/mp4; codecs="mp4a.40.2"',
        mimeFor: () => null,
      },
      fakeDeps(source, recorder),
    )
    source.open()
    await settle()
    const buf = source.activeSourceBuffers[0]
    expect(buf !== undefined, 'no source buffer').toBe(true)
    // The body ends after its init segment: one chunk, then done. The buffer is far ahead of
    // the playhead, in a range the playhead does not sit in.
    firstBody.push(new Uint8Array([1]))
    await settle()
    ;(buf as unknown as { _buffered: [number, number][] })._buffered = [[5, 200]]
    // The playhead is at media 1, outside [5, 200]: it sits in no range.
    firstBody.end()
    await settle()
    // The body ended early: the engine is waiting, and it schedules a retry. The retry goes
    // from the body's own start (its range is gone), not from the far end of the buffer (200).
    expect(engine.state(), 'an early end was not a wait').toBe('waiting')
    // Advance past the first retry delay (1 s): the retry fetch is at the body's start, not
    // past the far range.
    const callsBefore = recorder.callsFor('/tracks/1/stream').length
    await new Promise((r) => setTimeout(r, 1_100))
    await settle()
    const retryCall = recorder.callsFor('/tracks/1/stream').at(-1)
    expect(
      recorder.callsFor('/tracks/1/stream').length - callsBefore === 1,
      'the early end did not schedule a retry',
    ).toBe(true)
    // The retry is from the body's own start (source 0), not from the far end of the buffer
    // (which would be source 199000, past the playhead's gap).
    expect(
      retryCall !== undefined && retryCall.url.includes('start_ms=0'),
      `the retry did not start from the body's own range (got ${retryCall?.url})`,
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('a far range does not end the stream', async () => {
    // The audio has reached the end of the file. The video body fed one second and ends; a far
    // range it did not feed runs past the file's end. That range is not the video's data, so
    // the video is not at its end, and the source is not ended.
    const t = await openEngine()
    for (let i = 0; i < 6; i += 1) {
      t.body(2).push(new Uint8Array([1]))
      await settle()
    }
    t.body(2).end()
    await settle()
    t.body(1).push(new Uint8Array([1]))
    await settle()
    setRanges(t.videoBuffer, [[5, 200]])
    t.body(1).end()
    await settle()
    expect(t.source.endOfStreamCalls.length, 'a far range ended the stream').toBe(0)
    expect(t.engine.state(), 'an early end was not a wait').toBe('waiting')
    t.close()
  })

  it('a seek drops the held chunk', async () => {
    // A chunk the buffer refused for quota is held, then a seek restarts the stream. The held
    // chunk is the old position's: it must never be appended, and the new body must be read.
    const t = await openEngine({ durationMs: 120_000 })
    t.body(1).push(new Uint8Array([1]))
    await settle()
    t.videoBuffer.makeNextAppendThrowQuota(2)
    t.body(1).push(new Uint8Array([7, 7, 7]))
    await settle()
    expect(t.videoBuffer.log.quotas, 'the chunk was not refused twice').toBe(2)
    expect(t.videoBuffer.log.appends.length, 'the refused chunk was appended').toBe(1)
    t.video.currentTime = 20
    await settle()
    expect(t.recorder.callsFor('/tracks/1/stream').length, 'the seek did not restart').toBe(2)
    t.body(1).push(new Uint8Array([1]))
    await settle()
    expect(t.videoBuffer.log.appends.length, 'the new body was not read').toBe(2)
    // Past the hold timer too: the old chunk never goes in.
    await sleep(1_100)
    await settle()
    expect(
      t.videoBuffer.log.appends.some((chunk) => chunk.byteLength === 3),
      'the old position\'s held chunk was appended into the new stream',
    ).toBe(false)
    t.close()
  })

  it('a held chunk is offered again on a timer', async () => {
    // The first chunk after a seek is refused for quota and held. It is the data at the
    // playhead, so the element fires no `timeupdate` and the buffer no `updateend`: only the
    // engine's own timer can offer it again.
    const t = await openEngine({ durationMs: 120_000 })
    for (let i = 0; i < 3; i += 1) {
      t.body(1).push(new Uint8Array([1]))
      await settle()
    }
    t.video.currentTime = 20
    await settle()
    t.videoBuffer.makeNextAppendThrowQuota(2)
    t.body(1).push(new Uint8Array([1]))
    await settle()
    expect(t.videoBuffer.log.quotas, 'the chunk was not refused twice').toBe(2)
    expect(t.videoBuffer.log.appends.length, 'the refused chunk was appended').toBe(3)
    await sleep(1_100)
    await settle()
    expect(t.videoBuffer.log.appends.length, 'the held chunk was never offered again').toBe(4)
    t.close()
  })

  it('quota evicts the ranges away from the playhead', async () => {
    // After a seek to media 20, the buffer holds [0, 3]: not behind the playhead by the 60 s the
    // keep line needs, but a range the playhead is not in and the body does not feed. A full
    // buffer gives it up, so the chunk at the playhead fits.
    const t = await openEngine({ durationMs: 120_000 })
    for (let i = 0; i < 3; i += 1) {
      t.body(1).push(new Uint8Array([1]))
      await settle()
    }
    t.video.currentTime = 20
    await settle()
    t.videoBuffer.makeNextAppendThrowQuota(1)
    t.body(1).push(new Uint8Array([1]))
    await settle()
    expect(t.videoBuffer.log.removes, 'the range away from the playhead was not evicted').toEqual([[0, 3]])
    expect(t.videoBuffer.log.appends.length, 'the chunk did not go in after the eviction').toBe(4)
    t.close()
  })

  it('the end is measured on the range the body fed', async () => {
    // The playhead sits in an earlier range, [0.5, 2]; the video body feeds a later one that
    // runs past the file's end. When both bodies end, the file is over: the source is ended
    // once, and nothing waits or refetches.
    const t = await openEngine()
    t.body(1).push(new Uint8Array([1]))
    await settle()
    setRanges(t.videoBuffer, [[0.5, 2], [3, 4]])
    for (let i = 0; i < 3; i += 1) {
      t.body(1).push(new Uint8Array([1]))
      await settle()
    }
    for (let i = 0; i < 6; i += 1) {
      t.body(2).push(new Uint8Array([1]))
      await settle()
    }
    t.body(1).end()
    t.body(2).end()
    await settle()
    expect(t.video.currentTime, 'the playhead moved').toBe(1)
    expect(t.source.endOfStreamCalls.length, 'the end was not measured on the range the body fed').toBe(1)
    expect(t.engine.state(), 'a body that reached the end was taken for an early stop').toBe('playing')
    t.close()
  })

  it('a retry resumes from the range the body fed', async () => {
    // The playhead sits in [0.5, 2]; the video body fed [3, 5] and stops early. The retry goes
    // on from 5 (source 4000), not from the playhead's range end (source 1000), which would
    // fetch again what the buffer already holds.
    const t = await openEngine({ durationMs: 120_000 })
    t.body(1).push(new Uint8Array([1]))
    await settle()
    setRanges(t.videoBuffer, [[0.5, 2], [3, 4]])
    t.body(1).push(new Uint8Array([1]))
    await settle()
    t.body(1).end()
    await settle()
    expect(t.engine.state(), 'an early end was not a wait').toBe('waiting')
    await sleep(1_100)
    await settle()
    const calls = t.recorder.callsFor('/tracks/1/stream')
    expect(calls.length, 'the early end was not retried').toBe(2)
    expect(calls[1]?.url, 'the retry did not resume from the range the body fed').toContain('start_ms=4000')
    t.close()
  })

  it('a range just past the playhead holds the gate', async () => {
    // The playhead is at media 1.000 and the buffered range starts at 1.020: the first fragment
    // seldom starts on the exact millisecond. The playhead is in that range, so a range 130 s
    // ahead of it shuts the gate.
    const t = await openEngine()
    t.body(1).push(new Uint8Array([1]))
    await settle()
    setRanges(t.videoBuffer, [[1.02, 131]])
    // The read already waiting takes this chunk; the gate, measured after it, says stop.
    t.body(1).push(new Uint8Array([1]))
    await settle()
    const appendsAtGate = t.videoBuffer.log.appends.length
    t.body(1).push(new Uint8Array([1]))
    await settle()
    expect(
      t.videoBuffer.log.appends.length,
      "a range starting just past the playhead did not count as the playhead's: the gate stayed open",
    ).toBe(appendsAtGate)
    t.close()
  })

  it('an error after a seek stops the streams again', async () => {
    // The audio route fails: an error, and the video stream is stopped. A seek starts both again,
    // the audio fails again, and the new video stream must be stopped again too.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', () => ({ status: 500 }))
    const video = fakeVideo()
    document.body.appendChild(video)
    const engine = createEngine(video, { id: 'a', file: 0 }, engineProbe(), fakeDeps(source, recorder))
    source.open()
    await settle()
    expect(engine.state(), 'a 500 was not an error').toBe('error')
    expect(recorder.callsFor('/tracks/1/stream')[0]?.signal.aborted, 'the first error did not stop the video').toBe(true)
    video.currentTime = 3
    await settle()
    const videoCalls = recorder.callsFor('/tracks/1/stream')
    expect(videoCalls.length, 'the seek did not restart the video').toBe(2)
    expect(recorder.callsFor('/tracks/2/stream').length, 'the seek did not restart the audio').toBe(2)
    expect(engine.state(), 'the second 500 was not an error').toBe('error')
    expect(videoCalls[1]?.signal.aborted, 'the second error did not stop the video stream').toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('a seek during an audio switch keeps the new track', async () => {
    // The person picks the Italian audio and seeks before the switch has re-typed the buffer.
    // The player shows the Italian track as chosen, so the restart must fetch it, with the
    // buffer re-typed for it, and must not bring the English track back.
    const t = await openEngine({ durationMs: 120_000 })
    for (let i = 0; i < 2; i += 1) {
      t.body(2).push(new Uint8Array([1]))
      await settle()
    }
    t.engine.setAudio(PROBE.tracks[2] as MediaTrack)
    t.video.currentTime = 20
    await settle()
    await settle()
    await settle()
    // The switch's own fetch went out and the seek aborted it; the restart fetches the new
    // track again, at the seek, and that fetch is the live one.
    const italian = t.recorder.callsFor('/tracks/3/stream')
    expect(italian.length, 'the restart did not fetch the new audio track').toBe(2)
    expect(italian[0]?.signal.aborted, 'the interrupted switch fetch was not aborted').toBe(true)
    expect(italian[1]?.url, 'the new track was not fetched at the seek').toContain('start_ms=19000')
    expect(italian[1]?.signal.aborted, 'the restart fetch of the new track was stopped').toBe(false)
    expect(t.recorder.callsFor('/tracks/2/stream').length, 'the restart brought the old track back').toBe(1)
    expect(t.audioBuffer.log.changeTypes, 'the buffer was not re-typed for the new track').toEqual([
      'audio/mp4; codecs="opus"',
    ])
    t.close()
  })

  it('a held chunk that hits quota again stays ahead of the next', async () => {
    // A (3 bytes) is held for quota and B (2 bytes) waits in the body. When the timer offers A
    // again, the buffer refuses it once more and evicts a range to make room; the `updateend` of
    // that eviction must not start a read of B in the middle of A's turn. A goes in, then B,
    // once each, and nothing is an error.
    const t = await openEngine({ durationMs: 120_000 })
    for (let i = 0; i < 3; i += 1) {
      t.body(1).push(new Uint8Array([1]))
      await settle()
    }
    t.video.currentTime = 20
    await settle()
    t.videoBuffer.makeNextAppendThrowQuota(2)
    t.body(1).push(new Uint8Array([7, 7, 7]))
    await settle()
    t.body(1).push(new Uint8Array([8, 8]))
    await settle()
    expect(t.videoBuffer.log.appends.length, 'A or B went in while A was held').toBe(3)
    // A range away from the playhead for the second eviction to cut, and one more refusal.
    setRanges(t.videoBuffer, [[50, 60]])
    t.videoBuffer.makeNextAppendThrowQuota(1)
    const opsBefore = t.videoBuffer.log.ops.length
    await sleep(1_100)
    await settle()
    await settle()
    expect(t.videoBuffer.log.removes.at(-1), 'the second eviction did not run').toEqual([50, 60])
    const sizes = t.videoBuffer.log.appends.slice(3).map((chunk) => chunk.byteLength)
    expect(sizes, 'A did not go in before B, once each').toEqual([3, 2])
    expect(
      t.videoBuffer.log.ops.slice(opsBefore),
      'B was read while A was being evicted for',
    ).toEqual(['remove', 'append', 'append'])
    expect(t.engine.state(), 'the held re-append ended in an error').not.toBe('error')
    t.close()
  })

  it('a seek back after the end keeps one buffer per track', async () => {
    // Both bodies reach the end and the source is ended. A seek back into data the buffer does
    // not hold restarts the streams, and their first appends reopen the source, which fires
    // `sourceopen` again. The engine must not set itself up a second time.
    const errors: unknown[] = []
    const onError = (event: ErrorEvent): void => {
      errors.push(event.error ?? event.message)
    }
    window.addEventListener('error', onError)
    try {
      const t = await openEngine({}, 1_000)
      for (let i = 0; i < 6; i += 1) {
        t.body(1).push(new Uint8Array([1]))
        t.body(2).push(new Uint8Array([1]))
        await settle()
      }
      t.body(1).end()
      t.body(2).end()
      await settle()
      expect(t.source.readyState, 'the source did not end').toBe('ended')
      // The front of the file is evicted: the seek to media 2 lands in no buffered range.
      setRanges(t.videoBuffer, [[4, 6]])
      setRanges(t.audioBuffer, [[4, 6]])
      const appendsBefore = t.videoBuffer.log.appends.length
      t.video.currentTime = 2
      await settle()
      expect(t.recorder.callsFor('/tracks/1/stream').length, 'the seek did not restart').toBe(2)
      t.body(1).push(new Uint8Array([1]))
      t.body(2).push(new Uint8Array([1]))
      await settle()
      await settle()
      expect(t.source.readyState, 'the append did not reopen the source').toBe('open')
      expect(t.source.activeSourceBuffers.length, 'the reopen added buffers').toBe(2)
      expect(t.videoBuffer.log.appends.length, 'the restart did not append').toBe(appendsBefore + 1)
      expect(errors, 'the second sourceopen threw').toEqual([])
      expect(t.engine.state(), 'the restart after the end is an error').not.toBe('error')
      t.close()
    } finally {
      window.removeEventListener('error', onError)
    }
  })

  it('switching audio after the end plays the new track to the end', async () => {
    // The file has ended. The person picks another audio track: the engine switches (the
    // switch reopens the source), reads the new track to the end, and ends the source again.
    const t = await openEngine()
    for (let i = 0; i < 6; i += 1) {
      t.body(1).push(new Uint8Array([1]))
      t.body(2).push(new Uint8Array([1]))
      await settle()
    }
    t.body(1).end()
    t.body(2).end()
    await settle()
    expect(t.source.readyState, 'the source did not end').toBe('ended')
    expect(t.engine.setAudio(PROBE.tracks[2] as MediaTrack), 'the switch after the end was refused').toBe(true)
    await settle()
    await settle()
    await settle()
    expect(t.recorder.callsFor('/tracks/3/stream').length, 'the new track was not fetched').toBe(1)
    expect(t.audioBuffer.log.changeTypes, 'the buffer was not re-typed').toEqual(['audio/mp4; codecs="opus"'])
    for (let i = 0; i < 6; i += 1) {
      t.body(3).push(new Uint8Array([1]))
      await settle()
    }
    t.body(3).end()
    await settle()
    expect(t.source.endOfStreamCalls.length, 'the new track did not end the source again').toBe(2)
    t.close()
  })

  it('switching audio after an error restarts both streams', async () => {
    // The English audio route fails: an error, and every stream is stopped. Picking the Italian
    // track is a full restart: the video is fetched again with it, and the state leaves the error.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', () => ({ status: 500 }))
    recorder.answer('/tracks/3/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    const video = fakeVideo()
    document.body.appendChild(video)
    const engine = createEngine(video, { id: 'a', file: 0 }, engineProbe(), fakeDeps(source, recorder))
    source.open()
    await settle()
    expect(engine.state(), 'a 500 was not an error').toBe('error')
    expect(engine.setAudio(PROBE.tracks[2] as MediaTrack), 'the switch after an error was refused').toBe(true)
    await settle()
    await settle()
    await settle()
    const videoCalls = recorder.callsFor('/tracks/1/stream')
    expect(videoCalls.length, 'the switch did not restart the video').toBe(2)
    expect(videoCalls[1]?.signal.aborted, 'the restarted video was stopped').toBe(false)
    expect(recorder.callsFor('/tracks/3/stream').length, 'the new track was not fetched').toBe(1)
    expect(engine.state(), 'the switch left the engine in the error').toBe('playing')
    engine.destroy()
    document.body.removeChild(video)
  })

  it('a later audio start keeps the old audio up to it', async () => {
    // The audio buffer holds [0, 5] and the playhead is at 1. The new track's body answers
    // `X-Fbtt-Start-Ms: 2500` (media 3.5), later than asked: the old audio is cut from 3.5, so
    // the playhead keeps the old track up to the new data rather than a gap.
    const t = await openEngine({ durationMs: 120_000 })
    t.recorder.answer('/tracks/3/stream', () => ({ startMs: 2500, body: () => new FakeBody() }))
    for (let i = 0; i < 5; i += 1) {
      t.body(2).push(new Uint8Array([1]))
      await settle()
    }
    t.engine.setAudio(PROBE.tracks[2] as MediaTrack)
    await settle()
    await settle()
    await settle()
    expect(t.audioBuffer.log.removes, 'the old audio was not cut where the new body starts').toEqual([[3.5, 5]])
    expect(t.audioBuffer.log.changeTypes.length, 'the buffer was not re-typed').toBe(1)
    t.close()
  })

  it('a refused audio switch keeps the selection', async () => {
    // A source that never opens: the engine has no audio buffer, so it refuses the switch, and
    // the Audio menu must not show the Italian track as chosen while the English one plays.
    class NeverOpens extends FakeMediaSource {
      static isTypeSupported(mime: string): boolean {
        return /avc1|mp4a|opus/.test(mime)
      }
      open(): void {}
    }
    vi.stubGlobal('MediaSource', NeverOpens)
    vi.stubGlobal('fetch', fakeFetch().fetch)
    const { client } = probeClient()
    const { container } = render(<Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />)
    await settle()
    fireEvent.keyDown(container.querySelector('dialog') as HTMLElement, { key: 'a' })
    await settle()
    fireEvent.click(screen.getByRole('button', { name: 'Audio' }))
    await settle()
    const chosen = screen
      .getAllByRole('option')
      .filter((option) => option.getAttribute('aria-selected') === 'true')
      .map((option) => option.textContent ?? '')
    expect(
      chosen.some((text) => text.startsWith('ita')),
      `a refused switch showed the new track as chosen (${JSON.stringify(chosen)})`,
    ).toBe(false)
  })
})

/** A WebM the browser plays on its own: the native path, the element's own controls. */
const NATIVE_PROBE: MediaProbe = {
  container: 'webm',
  duration_ms: 4000,
  time_offset_ms: 0,
  tracks: [
    track({ id: 1, kind: 'video', codec: 'vp9', mime_codecs: ['vp09.00.10.08'], default: true }),
    track({ id: 2, kind: 'audio', codec: 'opus', mime_codecs: ['opus'], default: true }),
  ],
  external_subtitles: [],
}

/** Render the player on the native path: jsdom's `canPlayType` answers nothing, so WebM is said to play. `shell` renders it as the desktop app draws it. */
async function renderNative(
  shell?: DesktopPlayer,
): Promise<{ container: HTMLElement; restore(): void }> {
  const spy = vi.spyOn(HTMLMediaElement.prototype, 'canPlayType').mockImplementation((mime: string) =>
    mime.startsWith('video/webm') ? 'maybe' : '',
  )
  const { client } = probeClient(NATIVE_PROBE)
  const player = <Player id="a" file={0} name="clip.webm" client={client} onClose={() => {}} />
  const { container } = render(
    shell === undefined ? (
      player
    ) : (
      <DesktopPlayerContext.Provider value={shell}>{player}</DesktopPlayerContext.Provider>
    ),
  )
  await settle()
  return { container, restore: () => spy.mockRestore() }
}

/** Render the remuxed player over a fake `fetch` the engine reads as `window.fetch`. */
async function renderRemux(
  probe: MediaProbe = PROBE,
  beforeRender?: (recorder: ReturnType<typeof fakeFetch>) => void,
  wrap?: (player: ReactNode) => ReactNode,
): Promise<{
  container: HTMLElement
  recorder: ReturnType<typeof fakeFetch>
  video: HTMLVideoElement
  dialog: HTMLDialogElement
}> {
  const recorder = fakeFetch()
  let videoCalls = 0
  recorder.answer('/tracks/1/stream', () => {
    videoCalls += 1
    return { startMs: videoCalls === 1 ? 0 : 3000, body: () => new FakeBody() }
  })
  recorder.answer('/tracks/2/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
  beforeRender?.(recorder)
  vi.stubGlobal('fetch', recorder.fetch)
  const { client } = probeClient(probe)
  const player = <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />
  const { container } = render(wrap === undefined ? player : wrap(player))
  await settle()
  const video = container.querySelector('video') as HTMLVideoElement
  const dialog = container.querySelector('dialog') as HTMLDialogElement
  return { container, recorder, video, dialog }
}

describe('the final review fixes', () => {
  it('a failed resume keeps the playhead', async () => {
    // The video body stops early; its resume gets a 504, the normal answer of a slow torrent.
    // The next try must only ask again from where the buffer ends: a restart of the whole start
    // would move the playhead to the far end of the buffered range and skip what lies between.
    const t = await openEngine({ durationMs: 120_000 })
    for (let i = 0; i < 2; i += 1) {
      t.body(1).push(new Uint8Array([1]))
      await settle()
    }
    expect(t.video.currentTime, 'the start did not land at media 1').toBe(1)
    let busy = true
    t.recorder.answer('/tracks/1/stream', () =>
      busy ? { status: 504 } : { startMs: 1000, body: () => new FakeBody() },
    )
    vi.useFakeTimers()
    try {
      t.body(1).end()
      await vi.advanceTimersByTimeAsync(1_100)
      expect(t.recorder.callsFor('/tracks/1/stream').length, 'the early end was not retried').toBe(2)
      busy = false
      await vi.advanceTimersByTimeAsync(2_100)
      const calls = t.recorder.callsFor('/tracks/1/stream')
      expect(calls.length, 'the failed resume was not asked again').toBe(3)
      expect(calls[2]?.url, 'the resume did not ask from the buffered end').toContain('start_ms=1000')
      expect(t.video.currentTime, 'the failed resume moved the playhead').toBe(1)
      expect(t.recorder.callsFor('/tracks/2/stream').length, 'the failed resume restarted the audio').toBe(1)
    } finally {
      vi.useRealTimers()
    }
    t.close()
  })

  it('a busy answer after a seek fetches the new position', async () => {
    // The seek's audio follow-up gets a 503. Its retry must ask for the new position, not resume
    // the range the old body fed at the old position.
    const t = await openEngine({ durationMs: 120_000 })
    for (let i = 0; i < 2; i += 1) {
      t.body(2).push(new Uint8Array([1]))
      await settle()
    }
    let busy = true
    t.recorder.answer('/tracks/2/stream', () =>
      busy ? { status: 503 } : { startMs: 19_000, body: () => new FakeBody() },
    )
    t.video.currentTime = 20
    await settle()
    const asked = t.recorder.callsFor('/tracks/2/stream')
    expect(asked.length, 'the seek did not ask for the audio').toBe(2)
    expect(asked[1]?.url, 'the seek did not ask for the audio at the seek').toContain('start_ms=19000')
    busy = false
    await sleep(1_100)
    await settle()
    const calls = t.recorder.callsFor('/tracks/2/stream')
    expect(calls.length, 'the busy answer was not retried').toBe(3)
    expect(calls[2]?.url, 'the retry went back to the old position').toContain('start_ms=19000')
    t.close()
  })

  it('a busy answer during an audio switch starts at the playhead', async () => {
    // The new audio track's first body gets a 503. The buffer still holds the old track to media
    // 3; the retry must ask for the new track at the playhead, not at the old track's range end,
    // which would leave the old language playing up to it.
    const t = await openEngine({ durationMs: 120_000 })
    for (let i = 0; i < 3; i += 1) {
      t.body(2).push(new Uint8Array([1]))
      await settle()
    }
    let busy = true
    t.recorder.answer('/tracks/3/stream', () =>
      busy ? { status: 503 } : { startMs: 0, body: () => new FakeBody() },
    )
    expect(t.engine.setAudio(PROBE.tracks[2] as MediaTrack), 'the switch was refused').toBe(true)
    await settle()
    expect(t.recorder.callsFor('/tracks/3/stream').length, 'the switch did not ask for the new track').toBe(1)
    busy = false
    await sleep(1_100)
    await settle()
    await settle()
    const calls = t.recorder.callsFor('/tracks/3/stream')
    expect(calls.length, 'the busy answer was not retried').toBe(2)
    expect(calls[1]?.url, 'the retry of the switch did not start at the playhead').toContain('start_ms=0')
    expect(t.audioBuffer.log.removes, 'the old track was not cut at the playhead').toEqual([[1, 3]])
    t.close()
  })

  it('a seek back to the start point restarts', async () => {
    // The first start writes the playhead before the element has metadata, so no `seeking`
    // comes for it. A later seek back to that same point, outside the buffer, is the person's
    // and must restart the streams like any other.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    const { video, loadMetadata } = fakeVideoBeforeMetadata()
    document.body.appendChild(video)
    const engine = createEngine(video, { id: 'a', file: 0 }, engineProbe(), fakeDeps(source, recorder))
    source.open()
    await settle()
    expect(video.currentTime, 'the start did not land at media 1').toBe(1)
    loadMetadata()
    recorder.callsFor('/tracks/1/stream')[0]?.body?.push(new Uint8Array([1]))
    await settle()
    video.currentTime = 1
    await settle()
    await settle()
    expect(
      recorder.callsFor('/tracks/1/stream').length,
      'a seek back to the start point was taken for the engine\'s own move',
    ).toBe(2)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('the video plays inline', async () => {
    // Without `playsinline`, iPhone Safari takes the video into its own fullscreen player on
    // `play()`, past the controls, the menus and the subtitles.
    const remux = await renderRemux()
    expect(remux.video.hasAttribute('playsinline'), 'the remuxed video does not play inline').toBe(true)
    cleanup()
    const native = await renderNative()
    try {
      const video = native.container.querySelector('video') as HTMLVideoElement
      expect(video.hasAttribute('controls'), 'the native path did not render').toBe(true)
      expect(video.hasAttribute('playsinline'), 'the native video does not play inline').toBe(true)
    } finally {
      native.restore()
    }
  })

  it('fullscreen is asked of the frame inside the dialog, never of the dialog', async () => {
    // The Fullscreen specification refuses a `<dialog>`: Chromium rejects `requestFullscreen()` on
    // one with a `TypeError`, so asking the dialog is what makes the button do nothing. The frame
    // the dialog wraps is the element that gets it, and everything the player shows has to sit
    // inside it or it is invisible in fullscreen.
    const { container } = await renderRemux()
    const dialog = container.querySelector('dialog') as HTMLDialogElement
    const frame = container.querySelector('[data-player-frame]') as HTMLElement
    expect(frame, 'the dialog renders no [data-player-frame] element to ask for fullscreen').not.toBeNull()
    let dialogCalls = 0
    let frameCalls = 0
    Object.defineProperty(dialog, 'requestFullscreen', {
      value: () => {
        dialogCalls += 1
        // The rejection Chromium answers a dialog that asks for fullscreen.
        return Promise.reject(new TypeError('dialog'))
      },
      configurable: true,
    })
    Object.defineProperty(frame, 'requestFullscreen', {
      value: () => {
        frameCalls += 1
        return Promise.resolve()
      },
      configurable: true,
    })
    fireEvent.click(screen.getByRole('button', { name: 'Fullscreen' }))
    await settle()
    expect(frameCalls, 'the Fullscreen button did not ask the frame for fullscreen').toBe(1)
    expect(dialogCalls, 'the Fullscreen button asked the dialog for fullscreen').toBe(0)
    expect(frame.tagName, 'the element asked for fullscreen is not a div').toBe('DIV')
    expect(frame.parentElement, 'the frame is not the dialog\'s child').toBe(dialog)
    expect(dialog.children.length, 'the dialog renders something outside the frame').toBe(1)
    expect(frame.contains(container.querySelector('video')), 'the video sits outside the frame').toBe(true)
    expect(
      frame.contains(screen.getByRole('button', { name: 'Fullscreen' })),
      'the Fullscreen control sits outside the frame',
    ).toBe(true)
    expect(
      frame.contains(screen.getByRole('button', { name: 'Close player' })),
      'the Close player control sits outside the frame',
    ).toBe(true)
  })

  it('fullscreen falls back to the video on iPhone', async () => {
    // iPhone Safari has no `requestFullscreen` on elements and no `document.fullscreenElement`;
    // the video's own `webkitEnterFullscreen` is the fullscreen there is.
    const { video, container } = await renderRemux()
    const frame = container.querySelector('[data-player-frame]') as HTMLElement
    Object.defineProperty(frame, 'requestFullscreen', { value: undefined, configurable: true })
    Object.defineProperty(document, 'fullscreenElement', { value: undefined, configurable: true })
    let entered = 0
    ;(video as HTMLVideoElement & { webkitEnterFullscreen(): void }).webkitEnterFullscreen = () => {
      entered += 1
    }
    try {
      fireEvent.click(screen.getByRole('button', { name: 'Fullscreen' }))
      await settle()
      expect(entered, 'the Fullscreen button did not use the video fullscreen').toBe(1)
    } finally {
      delete (document as unknown as { fullscreenElement?: unknown }).fullscreenElement
    }
  })

  it('dragging the seek bar restarts once', async () => {
    const { recorder, video } = await renderRemux()
    makeVideoSeekable(video)
    const seek = screen.getByRole('slider', { name: 'Seek' }) as HTMLInputElement
    const before = recorder.callsFor('/tracks/1/stream').length
    fireEvent.pointerDown(seek)
    for (const value of ['1', '2', '3']) {
      fireEvent.input(seek, { target: { value } })
      await settle()
    }
    expect(recorder.callsFor('/tracks/1/stream').length - before, 'the drag sought before the release').toBe(0)
    expect(seek.value, 'the drag did not show where it is').toBe('3')
    fireEvent.pointerUp(seek)
    await settle()
    await settle()
    const calls = recorder.callsFor('/tracks/1/stream')
    expect(calls.length - before, 'the release did not seek exactly once').toBe(1)
    expect(calls.at(-1)?.url, 'the release did not seek to where the drag stopped').toContain('start_ms=3000')
  })

  it('the audio menu marks the playing track', async () => {
    await renderRemux()
    fireEvent.click(screen.getByRole('button', { name: 'Audio' }))
    await settle()
    const chosen = screen
      .getAllByRole('option')
      .filter((option) => option.getAttribute('aria-selected') === 'true')
      .map((option) => option.textContent ?? '')
    expect(chosen, 'the Audio menu did not mark the track that is playing').toEqual(['eng'])
  })

  it('opening a menu focuses its choices', async () => {
    await renderRemux()
    fireEvent.click(screen.getByRole('button', { name: 'Subtitles' }))
    await settle()
    const active = document.activeElement
    expect(
      active?.getAttribute('role') === 'option' && active.textContent === 'Off',
      `the open menu did not take the focus to its chosen option (focus on ${active?.outerHTML.slice(0, 60)})`,
    ).toBe(true)
  })

  it('arrows that open a menu leave the volume', async () => {
    const { video } = await renderRemux()
    const audio = screen.getByRole('button', { name: 'Audio' })
    audio.focus()
    fireEvent.keyDown(audio, { key: 'ArrowDown' })
    await settle()
    expect(audio.getAttribute('aria-expanded'), 'ArrowDown did not open the menu').toBe('true')
    expect(video.volume, 'the ArrowDown that opened the menu moved the volume').toBe(1)
    fireEvent.keyDown(audio, { key: 'ArrowUp' })
    await settle()
    fireEvent.keyDown(audio, { key: 'ArrowDown' })
    await settle()
    expect(video.volume, 'an arrow with the menu open moved the volume').toBe(1)
  })

  it('a press outside a menu closes it', async () => {
    await renderRemux()
    const audio = screen.getByRole('button', { name: 'Audio' })
    fireEvent.click(audio)
    await settle()
    expect(audio.getAttribute('aria-expanded'), 'the menu did not open').toBe('true')
    fireEvent.pointerDown(screen.getByRole('option', { name: 'eng' }))
    await settle()
    expect(audio.getAttribute('aria-expanded'), 'a press inside the menu closed it').toBe('true')
    fireEvent.pointerDown(screen.getByRole('slider', { name: 'Seek' }))
    await settle()
    expect(audio.getAttribute('aria-expanded'), 'a press outside the menu left it open').toBe('false')
  })

  it('the seek bar reads its time', async () => {
    await renderRemux()
    const seek = screen.getByRole('slider', { name: 'Seek' })
    expect(seek.getAttribute('aria-valuetext'), 'the Seek bar does not read its time').toBe('0:00 of 0:04')
  })

  it('an unplayable codec name is display-safe', async () => {
    const hostile: MediaProbe = {
      ...PROBE,
      tracks: [track({ id: 1, kind: 'video', codec: 'he‮vc\u0007', mime_codecs: ['hvc1.1.6.L93.B8'] })],
    }
    const { client } = probeClient(hostile)
    render(<Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />)
    await settle()
    expect(
      screen.queryByText('This browser cannot play hevc video.') !== null,
      'the codec name was drawn without displaySafe',
    ).toBe(true)
  })

  it('a file with no video says so', async () => {
    const audioOnly: MediaProbe = {
      ...PROBE,
      tracks: [track({ id: 1, kind: 'audio', codec: 'flac', mime_codecs: ['flac'] })],
    }
    const { client } = probeClient(audioOnly)
    render(<Player id="a" file={0} name="song.mkv" client={client} onClose={() => {}} />)
    await settle()
    expect(
      screen.queryByText('This file has no video track to play.') !== null,
      'a file with no video was described as an unplayable video codec',
    ).toBe(true)
    expect(screen.queryByRole('button', { name: 'Download' }) !== null, 'the file was not offered for download').toBe(true)
  })

  it('keys on the native video stay with its controls', async () => {
    const native = await renderNative()
    try {
      const video = native.container.querySelector('video') as HTMLVideoElement
      for (const key of [' ', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown']) {
        expect(fireEvent.keyDown(video, { key }), `the player took ${JSON.stringify(key)} from the native controls`).toBe(true)
      }
    } finally {
      native.restore()
    }
  })

  it('the native video is in the tab trap', async () => {
    const native = await renderNative()
    try {
      const video = native.container.querySelector('video') as HTMLVideoElement
      expect(video.matches(FOCUSABLE_SELECTOR), 'the native video is not one of the dialog\'s stops').toBe(true)
      // Tab from Close goes on to the video, the way a browser walks into its controls, rather
      // than wrapping back to Close as if Close were the dialog's last stop.
      const close = screen.getByRole('button', { name: 'Close player' })
      close.focus()
      expect(fireEvent.keyDown(close, { key: 'Tab' }), 'Tab from Close wrapped past the native video').toBe(true)
    } finally {
      native.restore()
    }
  })

  it('a remembered position starts with one fetch per track', async () => {
    // The start at the remembered point is written before the element has metadata, so it
    // becomes the element's default start position, and the element seeks there when the
    // metadata arrives: by then the video has fed data. That seek is the start itself, not a
    // person's, and must not restart a body that is working.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 3000, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', () => ({ startMs: 3000, body: () => new FakeBody() }))
    const { video, loadMetadata } = fakeVideoBeforeMetadata()
    document.body.appendChild(video)
    const engine = createEngine(video, { id: 'a', file: 0 }, engineProbe(), fakeDeps(source, recorder))
    engine.seek(3000)
    source.open()
    await settle()
    expect(video.currentTime, 'the start did not land at the remembered position').toBe(4)
    recorder.callsFor('/tracks/1/stream')[0]?.body?.push(new Uint8Array([1]))
    await settle()
    loadMetadata()
    await settle()
    await settle()
    expect(recorder.callsFor('/tracks/1/stream').length, 'the metadata seek restarted the video').toBe(1)
    expect(recorder.callsFor('/tracks/2/stream').length, 'the metadata seek restarted the audio').toBe(1)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('tabbing out of a menu closes it', async () => {
    const { video } = await renderRemux()
    const audio = screen.getByRole('button', { name: 'Audio' })
    fireEvent.click(audio)
    await settle()
    const option = screen.getByRole('option', { name: 'eng' })
    expect(document.activeElement, 'the open menu did not take the focus').toBe(option)
    // Tab past the last choice: the focus goes on to the next control, outside the menu.
    const next = screen.getByRole('button', { name: 'Subtitles' })
    fireEvent.blur(option, { relatedTarget: next })
    next.focus()
    await settle()
    expect(audio.getAttribute('aria-expanded'), 'the menu stayed open with the focus outside it').toBe('false')
    expect(document.activeElement, 'closing the menu took the focus back').toBe(next)
    // The player's keys work again: `m` mutes.
    fireEvent.keyDown(next, { key: 'm' })
    await settle()
    expect(video.muted, 'the keys stayed off after the menu lost the focus').toBe(true)
  })

  it('the seek bar stays where it was released', async () => {
    // The release seeks outside the buffer, and no `timeupdate` comes until the data does: the
    // bar must stay where it was let go, not jump back to the old time.
    const { video } = await renderRemux()
    makeVideoSeekable(video)
    const seek = screen.getByRole('slider', { name: 'Seek' }) as HTMLInputElement
    fireEvent.pointerDown(seek)
    fireEvent.input(seek, { target: { value: '3' } })
    await settle()
    fireEvent.pointerUp(seek)
    expect(seek.value, 'the bar jumped back on release').toBe('3')
    await settle()
    expect(seek.value, 'the bar jumped back while waiting for data').toBe('3')
  })
})

/** Write `navigator.userAgent` the way a test needs it, and hand back the undo. */
function setUserAgent(userAgent: string): () => void {
  const own = Object.getOwnPropertyDescriptor(window.navigator, 'userAgent')
  Object.defineProperty(window.navigator, 'userAgent', {
    value: userAgent,
    configurable: true,
    writable: true,
  })
  return (): void => {
    if (own !== undefined) {
      Object.defineProperty(window.navigator, 'userAgent', own)
    } else {
      delete (window.navigator as unknown as Record<string, unknown>).userAgent
    }
  }
}

describe('player failures say why', () => {
  it('element decode error reports the codec', async () => {
    // Chrome's real Windows failure: the element raises `error` (code 3) with its own words, and
    // the player must say which codec broke and show the system's message, not just the old line.
    const t = await renderRemux()
    act(() => {
      setElementError(t.video, 'PIPELINE_ERROR_DECODE', true)
    })
    await settle()
    expect(
      screen.getByText('Playback failed: this system could not decode the h264 video.') !== null,
      'the failed player did not name the codec it could not decode',
    ).toBe(true)
    expect(
      screen.getByText('PIPELINE_ERROR_DECODE') !== null,
      'the failed player did not show the system error message',
    ).toBe(true)
  })

  it('append after element error is a decode failure', async () => {
    // The engine's real sequence on a dead decoder: the element fails first, and the next
    // `appendBuffer` throws `InvalidStateError`. The append throw must not be filed as the cause:
    // the element's error is, with the element's own message.
    const t = await openEngine()
    t.body(1).push(new Uint8Array([1]))
    await settle()
    expect(t.engine.state(), 'the first append did not land').not.toBe('error')
    setElementError(t.video, 'PIPELINE_ERROR_DECODE')
    t.videoBuffer.makeNextAppendThrow('InvalidStateError', 'The source buffer is in the invalid state.')
    t.body(1).push(new Uint8Array([2]))
    await settle()
    expect(t.engine.state(), 'an append after a decode failure was not an error').toBe('error')
    const failure = t.engine.failure()
    expect(failure !== null, 'the throw after the element error recorded nothing').toBe(true)
    expect(failure?.kind, 'a throw after an element error was not called a decode failure').toBe('decode')
    expect(failure?.role, 'the decode failure did not say which track').toBe('video')
    expect(failure?.detail, 'the element message was not kept').toBe('PIPELINE_ERROR_DECODE')
    t.close()
  })

  it('sourcebuffer error event is not a success', async () => {
    // A `SourceBuffer` that fires `error` ends the stream: its `updateend` after the failed append
    // is the end of the failure, not a success, and the engine must say which track broke.
    const t = await openEngine()
    t.videoBuffer.dispatchEvent(new Event('error'))
    await settle()
    expect(t.engine.state(), 'a sourcebuffer error left the engine going').toBe('error')
    const failure = t.engine.failure()
    expect(failure !== null, 'the sourcebuffer error recorded nothing').toBe(true)
    expect(failure?.role, 'the sourcebuffer error did not say which track').toBe('video')
    expect(failure?.kind, 'a sourcebuffer error was not a decode failure').toBe('decode')
    expect(failure?.mime).toBe('video/mp4; codecs="avc1.64000A"')
    t.close()
  })

  it('addSourceBuffer throw is an error, not loading forever', async () => {
    // A source that refuses the buffer leaves the engine with nothing to append to: it is done,
    // and it must say so with the track and the browser's own words, not sit in `loading`.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    const video = fakeVideo()
    document.body.appendChild(video)
    const engine = createEngine(video, { id: 'a', file: 0 }, engineProbe(), fakeDeps(source, recorder))
    source.makeNextAddSourceBufferThrow('NotSupportedError', 'the mime is not supported here')
    source.open()
    await settle()
    expect(engine.state(), 'a refused addSourceBuffer left the player loading forever').toBe('error')
    const failure = engine.failure()
    expect(failure !== null, 'the refused buffer recorded nothing').toBe(true)
    expect(failure?.role, 'the refused buffer did not say which track').toBe('video')
    expect(failure?.kind, 'a refused addSourceBuffer was not a buffer failure').toBe('buffer')
    expect(failure?.mime).toBe('video/mp4; codecs="avc1.64000A"')
    expect(failure?.status).toBe(null)
    expect(failure?.detail).toBe('the mime is not supported here')
    engine.destroy()
    document.body.removeChild(video)
  })

  it('server error names the status', async () => {
    // The video stream answers 415 with the route's own JSON error body: the player names the
    // status, shows the server's message, and keeps the file downloadable.
    await renderRemux(PROBE, (recorder) => {
      recorder.answer('/tracks/1/stream', {
        status: 415,
        json: { error: 'unsupported_media', message: 'x' },
      })
    })
    expect(
      screen.getByText('Playback failed: the server answered 415.') !== null,
      'the failed player did not name the status the server answered',
    ).toBe(true)
    expect(screen.getByText('x') !== null, 'the server message was not shown').toBe(true)
    expect(
      screen.getByRole('button', { name: 'Download' }) !== null,
      'a failed video offers no way to download it',
    ).toBe(true)
  })

  it('audio failure retries without audio once', async () => {
    // The real Windows 11 24H2 case: an AC-3 track with no decoder. The picture is fine, so the
    // player re-opens the file once with no audio, says the video plays without sound, and keeps
    // the failure from killing the video; a second failure is the final word.
    const t = await renderRemux()
    const first = mediaSources.at(-1) as FakeMediaSource
    const audioBuffer = first.activeSourceBuffers[1] as FakeSourceBuffer
    act(() => {
      audioBuffer.dispatchEvent(new Event('error'))
    })
    await settle()
    await settle()
    const videoCalls = t.recorder.callsFor('/tracks/1/stream')
    expect(videoCalls.length, 'the audio failure did not start the video again').toBe(2)
    expect(videoCalls[1]?.url, 'the retry did not resume the video where it was').toContain('start_ms=0')
    expect(t.recorder.callsFor('/tracks/2/stream').length, 'the retry fetched the audio again').toBe(1)
    expect(
      screen.getByText('This audio track cannot be played here, so the video plays without sound.') !== null,
      'the retry played without telling the person there is no sound',
    ).toBe(true)
    const second = mediaSources.at(-1) as FakeMediaSource
    expect(second !== first, 'the retry re-used the first media source').toBe(true)
    expect(second.activeSourceBuffers.length, 'the retry opened an audio buffer').toBe(1)
    const videoBuffer2 = second.activeSourceBuffers[0] as FakeSourceBuffer
    act(() => {
      videoBuffer2.dispatchEvent(new Event('error'))
    })
    await settle()
    expect(
      screen.getByText('Playback failed: this system could not decode the h264 video.') !== null,
      'the second failure did not show the final error',
    ).toBe(true)
  })

  it('windows hevc hint', async () => {
    // The Windows case the bug was filed from: `isTypeSupported` says yes to HEVC, the decoder is
    // missing, and the fix is a purchase. The hint belongs on Windows and nowhere else.
    const hevcProbe: MediaProbe = {
      ...PROBE,
      tracks: [
        track({ id: 1, kind: 'video', codec: 'hevc', mime_codecs: ['hvc1.1.6.L93.B8'], default: true }),
      ],
    }
    class HevcBrowserMediaSource extends FakeMediaSource {
      static isTypeSupported(mime: string): boolean {
        return /hvc1|mp4a|opus/.test(mime)
      }
      constructor() {
        super()
        mediaSources.push(this)
      }
    }
    vi.stubGlobal('MediaSource', HevcBrowserMediaSource)
    const hint = 'On Windows, HEVC video needs the HEVC Video Extensions from the Microsoft Store.'
    const restoreWindows = setUserAgent(
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36',
    )
    try {
      const windows = await renderRemux(hevcProbe)
      act(() => {
        setElementError(windows.video, 'PIPELINE_ERROR_DECODE', true)
      })
      await settle()
      expect(
        screen.getByText('Playback failed: this system could not decode the hevc video.') !== null,
        'the HEVC player did not name the codec',
      ).toBe(true)
      expect(screen.getByText(hint) !== null, 'a Windows HEVC decode failure did not name the extension').toBe(true)
    } finally {
      restoreWindows()
    }
    cleanup()
    const restoreMac = setUserAgent(
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36',
    )
    try {
      const mac = await renderRemux(hevcProbe)
      act(() => {
        setElementError(mac.video, 'PIPELINE_ERROR_DECODE', true)
      })
      await settle()
      expect(screen.queryByText(hint) === null, 'the Windows HEVC hint showed on a Mac').toBe(true)
    } finally {
      restoreMac()
    }
  })
})

describe('failure follow-ups', () => {
  it('an endless error body times out into an error', async () => {
    // A 500 whose body never ends must not hold the player in `loading` forever and must not
    // grow memory without end: the read is capped, the timer answers, and the stream is closed.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', { status: 500, endlessBody: true })
    const video = fakeVideo()
    document.body.appendChild(video)
    const engine = createEngine(video, { id: 'a', file: 0 }, engineProbe(), fakeDeps(source, recorder))
    vi.useFakeTimers()
    try {
      source.open()
      await vi.advanceTimersByTimeAsync(500)
      expect(engine.state(), 'the video did not start while the audio refused').toBe('playing')
      await vi.advanceTimersByTimeAsync(1_400)
      expect(engine.state(), 'the endless error body was already answered').toBe('playing')
      await vi.advanceTimersByTimeAsync(300)
      expect(engine.state(), 'a 500 with an endless body never reached the error state').toBe('error')
      const failure = engine.failure()
      expect(failure?.kind, 'the endless body failure was not the server').toBe('server')
      expect(failure?.status, 'the endless body failure did not name the status').toBe(500)
      expect(failure?.detail, 'a body that never said anything became a detail').toBe(null)
      const call = recorder.callsFor('/tracks/2/stream')[0]
      expect(
        (call?.response as unknown as { canceled: boolean } | undefined)?.canceled === true,
        'the unread error body was left open',
      ).toBe(true)
    } finally {
      engine.destroy()
      document.body.removeChild(video)
      vi.useRealTimers()
    }
  })

  it('a plain text error body says its own words', async () => {
    // Not every refusal is JSON. When the body is plain words, those words are what the person
    // should see - the old code threw the body away for failing to parse.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', { status: 500, text: 'the audio route gave up' })
    const video = fakeVideo()
    document.body.appendChild(video)
    const engine = createEngine(video, { id: 'a', file: 0 }, engineProbe(), fakeDeps(source, recorder))
    source.open()
    await settle()
    expect(engine.state(), 'a 500 refusal was not an error').toBe('error')
    const failure = engine.failure()
    expect(failure?.role, 'the 500 refusal did not say the audio').toBe('audio')
    expect(failure?.kind, 'the 500 refusal was not the server').toBe('server')
    expect(failure?.detail, 'the plain text body was thrown away').toBe('the audio route gave up')
    engine.destroy()
    document.body.removeChild(video)
  })

  it('an error body past the cap keeps its raw head', async () => {
    // An error body far past the read cap is truncated, so it no longer parses as JSON: the
    // player then shows the body's own opening words rather than the message it cannot reach.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    const message = 'a'.repeat(4_300)
    const raw = JSON.stringify({ error: 'unsupported_media', message })
    expect(raw.length > 4_096, 'the fixture body was not past the cap').toBe(true)
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', { status: 500, text: raw })
    const video = fakeVideo()
    document.body.appendChild(video)
    const engine = createEngine(video, { id: 'a', file: 0 }, engineProbe(), fakeDeps(source, recorder))
    source.open()
    await settle()
    expect(engine.state(), 'a large refusal was not an error').toBe('error')
    const failure = engine.failure()
    expect(failure?.detail, 'the capped body did not surface as its own text').toBe(raw.slice(0, 300))
    const call = recorder.callsFor('/tracks/2/stream')[0]
    expect(
      (call?.response as unknown as { canceled: boolean } | undefined)?.canceled === true,
      'the capped error body was left open',
    ).toBe(true)
    engine.destroy()
    document.body.removeChild(video)
  })

  it('a destroyed engine stops listening to its buffers', async () => {
    // The teardown takes the buffer `error` listener off: a SourceBuffer that still has the
    // listener, or an engine that answers it after being destroyed, reports failures nobody is
    // listening for any more.
    const t = await openEngine()
    const wasPlaying = t.engine.state()
    t.close()
    // jsdom's `EventTarget` has no `listenerCount`, so the listener's absence is read the way
    // the engine would feel it: an event that finds no listener changes nothing at all.
    t.videoBuffer.dispatchEvent(new Event('error'))
    expect(t.engine.state(), 'a destroyed engine still answers its buffers').toBe(wasPlaying)
    expect(t.engine.failure(), 'a destroyed engine recorded a failure nobody asked for').toBe(null)
  })

  it('audio menu after a drop offers the other tracks', async () => {
    // The failed track is not playable on this system and must not be shown as the chosen one:
    // the menu marks it dead, marks nothing playing, and offers the other track.
    const t = await renderRemux()
    const first = mediaSources.at(-1) as FakeMediaSource
    const audioBuffer = first.activeSourceBuffers[1] as FakeSourceBuffer
    act(() => {
      audioBuffer.dispatchEvent(new Event('error'))
    })
    await settle()
    await settle()
    expect(
      screen.getByText('This audio track cannot be played here, so the video plays without sound.') !== null,
      'the dropped file does not say it is playing without sound',
    ).toBe(true)
    fireEvent.click(screen.getByRole('button', { name: 'Audio' }))
    await settle()
    const options = screen.getAllByRole('option')
    const failedOption = options.find((option) => (option.textContent ?? '').startsWith('eng')) as
      | HTMLButtonElement
      | undefined
    expect(failedOption !== undefined, 'the Audio menu lost the failed track').toBe(true)
    expect(failedOption!.disabled === true, 'the failed track is still offered as playable').toBe(true)
    expect(
      (failedOption!.textContent ?? '').includes('not playable here'),
      'the failed track does not say why it cannot be chosen',
    ).toBe(true)
    const ita = options.find((option) => (option.textContent ?? '').startsWith('ita')) as
      | HTMLButtonElement
      | undefined
    expect(ita !== undefined && ita.disabled === false, 'the other track is not offered').toBe(true)
    expect(
      options.filter((option) => option.getAttribute('aria-selected') === 'true').length,
      'the menu still marks the dead track as playing',
    ).toBe(0)
    expect(
      t.recorder.callsFor('/tracks/1/stream').length,
      'the retry did not ask for the video again',
    ).toBe(2)
  })

  it('choosing another track after a drop restarts with it', async () => {
    // Once a track has failed, choosing another one is a fresh open on the chosen track, at the
    // point the playhead stands: the engine with the dead track has no buffer to switch.
    const t = await renderRemux(PROBE, (recorder) => {
      recorder.answer('/tracks/1/stream', () => ({ startMs: 3_000, body: () => new FakeBody() }))
      recorder.answer('/tracks/2/stream', () => ({ startMs: 3_000, body: () => new FakeBody() }))
      recorder.answer('/tracks/3/stream', () => ({ startMs: 3_000, body: () => new FakeBody() }))
    })
    const first = mediaSources.at(-1) as FakeMediaSource
    act(() => {
      ;(first.activeSourceBuffers[1] as FakeSourceBuffer).dispatchEvent(new Event('error'))
    })
    await settle()
    await settle()
    const retry = mediaSources.at(-1) as FakeMediaSource
    expect(retry !== first, 'the audio-less retry did not make a fresh engine').toBe(true)
    fireEvent.click(screen.getByRole('button', { name: 'Audio' }))
    await settle()
    fireEvent.click(screen.getByRole('option', { name: 'ita' }))
    await settle()
    await settle()
    const chosen = mediaSources.at(-1) as FakeMediaSource
    expect(chosen !== retry, 'choosing the other track did not re-open the file on it').toBe(true)
    const audioCalls = t.recorder.callsFor('/tracks/3/stream')
    expect(audioCalls.length, 'choosing the other track did not ask for its audio').toBe(1)
    expect(
      audioCalls[0]?.url,
      'the chosen track did not start where the playhead stands',
    ).toContain('start_ms=3000')
    expect(
      chosen.activeSourceBuffers.map((buffer) => buffer.mimeType),
      'the engine did not open the buffer of the chosen track',
    ).toEqual(['video/mp4; codecs="avc1.64000A"', 'audio/mp4; codecs="opus"'])
    expect(
      screen.queryByText('This audio track cannot be played here, so the video plays without sound.') === null,
      'the no-sound notice stayed while the chosen track plays',
    ).toBe(true)
    fireEvent.click(screen.getByRole('button', { name: 'Audio' }))
    await settle()
    const options = screen.getAllByRole('option')
    expect(
      options.filter((option) => option.getAttribute('aria-selected') === 'true').map((option) => option.textContent ?? ''),
      'the chosen track is not marked as playing',
    ).toEqual(['ita'])
    const eng = options.find((option) => (option.textContent ?? '').includes('not playable here'))
    expect(eng !== undefined, 'the failed track came back as playable').toBe(true)
  })

  it('the error overlay leaves while the retry opens the file', async () => {
    // The audio-less retry replaces the engine; until the new one's video answers, the old
    // failure's overlay (and its Download) must come down: the file is opening again, not failed.
    const t = await renderRemux(PROBE, (recorder) => {
      let videoCalls = 0
      recorder.answer('/tracks/1/stream', () => {
        videoCalls += 1
        return videoCalls === 1 ? { startMs: 0, body: () => new FakeBody() } : { hang: true }
      })
    })
    const first = mediaSources.at(-1) as FakeMediaSource
    act(() => {
      ;(first.activeSourceBuffers[1] as FakeSourceBuffer).dispatchEvent(new Event('error'))
    })
    await settle()
    await settle()
    expect(
      t.recorder.callsFor('/tracks/1/stream').length,
      'the retry did not ask for the video again',
    ).toBe(2)
    expect(
      screen.queryByText(/Playback failed/) === null,
      'the stale error overlay stayed while the file was re-opening',
    ).toBe(true)
    expect(
      screen.getByText('This audio track cannot be played here, so the video plays without sound.') !== null,
      'the re-opening file does not say it is playing without sound',
    ).toBe(true)
  })

  it('no hevc hint on an audio server failure', async () => {
    // The HEVC hint belongs to a video decode failure on Windows: a 500 on the audio route is
    // neither, and shopping for a video extension would send the person after the wrong fix.
    const hevcProbe: MediaProbe = {
      ...PROBE,
      tracks: [
        track({ id: 1, kind: 'video', codec: 'hevc', mime_codecs: ['hvc1.1.6.L93.B8'], default: true }),
        track({ id: 2, kind: 'audio', codec: 'aac', mime_codecs: ['mp4a.40.2'], language: 'eng', default: true }),
      ],
    }
    class HevcBrowserMediaSource extends FakeMediaSource {
      static isTypeSupported(mime: string): boolean {
        return /hvc1|mp4a|opus/.test(mime)
      }
      constructor() {
        super()
        mediaSources.push(this)
      }
    }
    vi.stubGlobal('MediaSource', HevcBrowserMediaSource)
    const hint = 'On Windows, HEVC video needs the HEVC Video Extensions from the Microsoft Store.'
    const restoreWindows = setUserAgent(
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36',
    )
    try {
      await renderRemux(hevcProbe, (recorder) => {
        recorder.answer('/tracks/2/stream', { status: 500, json: { error: 'unsupported_media' } })
      })
      expect(
        screen.getByText('Playback failed: the server answered 500.') !== null,
        'the audio refusal did not name the status',
      ).toBe(true)
      expect(
        screen.queryByText(hint) === null,
        'a server failure on the audio track showed the HEVC purchase hint',
      ).toBe(true)
    } finally {
      restoreWindows()
    }
  })

  it('a replaced engine does not put its error back', async () => {
    // The player switches files: the old engine is gone, and a `SourceBuffer` that still carries
    // its listener must not bring its failure back onto the new file's screen.
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    vi.stubGlobal('fetch', recorder.fetch)
    const { client } = probeClient()
    const { rerender } = render(
      <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />,
    )
    await settle()
    const first = mediaSources[0] as FakeMediaSource
    const firstBuffer = first.activeSourceBuffers[0] as FakeSourceBuffer
    rerender(<Player id="a" file={1} name="movie.mkv" client={client} onClose={() => {}} />)
    await settle()
    expect(mediaSources.length, 'the new file did not get its own engine').toBe(2)
    act(() => {
      firstBuffer.dispatchEvent(new Event('error'))
    })
    await settle()
    expect(
      screen.queryByText(/Playback failed/) === null,
      'a replaced engine put its error back on the screen',
    ).toBe(true)
    expect(
      screen.getByRole('dialog') !== null,
      'the player lost the file it was opened on',
    ).toBe(true)
  })

  it('an audio server failure is a plain error, not a silent retry', async () => {
    // Retrying without audio is the answer to a track this system cannot decode. A 500 from the
    // audio route is the server's failure: it shows the server line, keeps every track offered,
    // and does not mute the video.
    const t = await renderRemux(PROBE, (recorder) => {
      recorder.answer('/tracks/2/stream', {
        status: 500,
        json: { error: 'boom', message: 'the audio route exploded' },
      })
    })
    expect(
      screen.getByText('Playback failed: the server answered 500.') !== null,
      'the audio refusal did not name the server and status',
    ).toBe(true)
    expect(
      screen.getByText('the audio route exploded') !== null,
      'the server message was not shown',
    ).toBe(true)
    expect(
      screen.queryByText('This audio track cannot be played here, so the video plays without sound.') === null,
      'a server failure took the video sound away without being asked',
    ).toBe(true)
    expect(mediaSources.length, 'the server failure started an unasked audio-less retry').toBe(1)
    fireEvent.click(screen.getByRole('button', { name: 'Audio' }))
    await settle()
    expect(
      screen.getAllByRole('option').some((option) => (option.textContent ?? '').startsWith('eng')),
      'a server refusal marked the track itself as not playable',
    ).toBe(true)
    expect(t.container.querySelector('video') !== null, 'the player lost its video').toBe(true)
  })

  it('a retry that never landed resumes from the remembered start', async () => {
    // The audio buffer fails at the source open, before the video landed, so the playhead never
    // moved off zero: the point to resume from is the remembered start the open was aimed at,
    // not the zero the element is sitting at.
    class RefusesAudioMediaSource extends FakeMediaSource {
      static isTypeSupported(mime: string): boolean {
        return /avc1|mp4a/.test(mime)
      }
      constructor() {
        super()
        mediaSources.push(this)
      }
      addSourceBuffer(mime: string): FakeSourceBuffer {
        if (mime.startsWith('audio/')) {
          throw new DOMException('this system will not open an audio buffer for that codec', 'NotSupportedError')
        }
        return super.addSourceBuffer(mime)
      }
    }
    vi.stubGlobal('MediaSource', RefusesAudioMediaSource)
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 3_000, body: () => new FakeBody() }))
    vi.stubGlobal('fetch', recorder.fetch)
    window.localStorage.setItem(positionKey('a', 0), '3')
    const { client } = probeClient()
    render(<Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />)
    await settle()
    await settle()
    expect(mediaSources.length, 'the retry after the audio refused at open did not make a new engine').toBe(2)
    expect(mediaSources[1].activeSourceBuffers.length, 'the audio-less retry opened an audio buffer').toBe(1)
    const asked = recorder.callsFor('/tracks/1/stream')
    expect(asked.length, 'the retry did not ask for the video again').toBe(1)
    expect(
      asked[0]?.url,
      'the retry lost the remembered start the video never reached',
    ).toContain('start_ms=3000')
    expect(
      screen.getByText('This audio track cannot be played here, so the video plays without sound.') !== null,
      'the no-sound retry did not say it is playing without sound',
    ).toBe(true)
  })
})

/**
 * Make a rendered player's element report its play state the way a browser's does, and count
 * its `play()` asks. Its `pause` moves the element without firing `pause`: that is exactly how
 * a `src` reload pauses an element, which is what an engine reopen does.
 */
function drivePlayState(video: HTMLVideoElement): { playCalls(): number } {
  let playing = false
  let asks = 0
  Object.defineProperty(video, 'paused', {
    get: () => !playing,
    set: (value: boolean) => {
      playing = !value
    },
    configurable: true,
  })
  video.play = (): Promise<void> => {
    asks += 1
    playing = true
    video.dispatchEvent(new Event('play'))
    return Promise.resolve()
  }
  video.pause = (): void => {
    playing = false
  }
  return {
    playCalls(): number {
      return asks
    },
  }
}

/** The answers every reopen test needs: all three tracks land at the same 3 s point. */
function reopensAtThreeSeconds(recorder: ReturnType<typeof fakeFetch>): void {
  recorder.answer('/tracks/1/stream', () => ({ startMs: 3_000, body: () => new FakeBody() }))
  recorder.answer('/tracks/2/stream', () => ({ startMs: 3_000, body: () => new FakeBody() }))
  recorder.answer('/tracks/3/stream', () => ({ startMs: 3_000, body: () => new FakeBody() }))
}

describe('reopening the file keeps the picture moving', () => {
  it('the retry keeps playing', async () => {
    // The audio-less retry replaces the engine and its `src`, and a reload pauses the element
    // with no `pause` the player could hear. The open that was playing must be asked to play
    // again on the new engine's first `canplay`.
    const t = await renderRemux()
    const drive = drivePlayState(t.video)
    t.video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(drive.playCalls(), 'the open did not start playback').toBe(1)
    const first = mediaSources.at(-1) as FakeMediaSource
    act(() => {
      ;(first.activeSourceBuffers[1] as FakeSourceBuffer).dispatchEvent(new Event('error'))
    })
    await settle()
    await settle()
    expect(mediaSources.at(-1) !== first, 'the retry did not make a fresh engine').toBe(true)
    t.video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(drive.playCalls(), 'the retry did not ask the video to play again').toBe(2)

    // The other half: the person paused first. The reload pauses the element too - silently -
    // so the retry must not press play for them, and the control must read the element: paused,
    // whatever the player last heard.
    cleanup()
    const u = await renderRemux()
    const drive2 = drivePlayState(u.video)
    u.video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(drive2.playCalls(), 'the open did not start playback').toBe(1)
    fireEvent.click(screen.getByRole('button', { name: 'Pause' }))
    await settle()
    const firstB = mediaSources.at(-1) as FakeMediaSource
    act(() => {
      ;(firstB.activeSourceBuffers[1] as FakeSourceBuffer).dispatchEvent(new Event('error'))
    })
    await settle()
    await settle()
    u.video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(drive2.playCalls(), 'the retry asked for playback the viewer had paused').toBe(1)
    expect(
      screen.queryByRole('button', { name: 'Play' }) !== null,
      'the reopen left the Pause control up while the element was paused',
    ).toBe(true)
  })

  it('a replacement track keeps playing', async () => {
    // Choosing a replacement track after a failure re-opens the file on the chosen track, and
    // that reopen pauses the element too: the play intent moves to the new open with it.
    const t = await renderRemux(PROBE, reopensAtThreeSeconds)
    const drive = drivePlayState(t.video)
    t.video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(drive.playCalls(), 'the open did not start playback').toBe(1)
    const first = mediaSources.at(-1) as FakeMediaSource
    act(() => {
      ;(first.activeSourceBuffers[1] as FakeSourceBuffer).dispatchEvent(new Event('error'))
    })
    await settle()
    await settle()
    t.video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(drive.playCalls(), 'the retry did not ask the video to play again').toBe(2)
    fireEvent.click(screen.getByRole('button', { name: 'Audio' }))
    await settle()
    fireEvent.click(screen.getByRole('option', { name: 'ita' }))
    await settle()
    await settle()
    expect(mediaSources.length, 'the chosen track did not open a fresh engine').toBe(3)
    t.video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(
      drive.playCalls(),
      'choosing the replacement track did not ask the video to play again',
    ).toBe(3)

    // The other half: the person paused before choosing. The track change must not start the
    // picture on its own.
    cleanup()
    const u = await renderRemux(PROBE, reopensAtThreeSeconds)
    const drive2 = drivePlayState(u.video)
    u.video.dispatchEvent(new Event('canplay'))
    await settle()
    const firstB = mediaSources.at(-1) as FakeMediaSource
    act(() => {
      ;(firstB.activeSourceBuffers[1] as FakeSourceBuffer).dispatchEvent(new Event('error'))
    })
    await settle()
    await settle()
    u.video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(drive2.playCalls(), 'the retry did not ask the video to play again').toBe(2)
    fireEvent.click(screen.getByRole('button', { name: 'Pause' }))
    await settle()
    fireEvent.click(screen.getByRole('button', { name: 'Audio' }))
    await settle()
    fireEvent.click(screen.getByRole('option', { name: 'ita' }))
    await settle()
    await settle()
    u.video.dispatchEvent(new Event('canplay'))
    await settle()
    expect(
      drive2.playCalls(),
      'the paused player started playing on its own when the replacement track opened',
    ).toBe(2)
  })

  it('a replacement track reopen waits for data', async () => {
    // The reopen on a chosen track replaces the picture: the player must say it is opening -
    // the waiting line covers the player's own reopen - rather than holding a stale word for
    // playing while nothing can play yet.
    const videoBodies: FakeBody[] = []
    await renderRemux(PROBE, (recorder) => {
      recorder.answer('/tracks/2/stream', () => ({ startMs: 3_000, body: () => new FakeBody() }))
      recorder.answer('/tracks/3/stream', { hang: true })
      recorder.answer('/tracks/1/stream', () => {
        const body = new FakeBody()
        videoBodies.push(body)
        return videoBodies.length >= 3 ? { hang: true } : { startMs: 3_000, body: () => body }
      })
    })
    const first = mediaSources.at(-1) as FakeMediaSource
    act(() => {
      ;(first.activeSourceBuffers[1] as FakeSourceBuffer).dispatchEvent(new Event('error'))
    })
    await settle()
    await settle()
    expect(
      screen.queryByText('Waiting for data...') === null,
      'the retry that got its picture showed the waiting line anyway',
    ).toBe(true)
    fireEvent.click(screen.getByRole('button', { name: 'Audio' }))
    await settle()
    fireEvent.click(screen.getByRole('option', { name: 'ita' }))
    await settle()
    await settle()
    expect(videoBodies.length, 'the chosen track did not open a fresh engine').toBe(3)
    expect(
      screen.queryByText('Waiting for data...') !== null,
      'the reopen on the chosen track does not show the player waiting for its data',
    ).toBe(true)
  })
})

describe('error bodies know an HTML page', () => {
  it('an html error page gives no detail', async () => {
    // A proxy or load balancer in front of the server answers in HTML. The overlay line naming
    // the status already says the server refused; the page itself is noise a person cannot use,
    // and other plain-text bodies stay as they were.
    const source = new FakeMediaSource()
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    recorder.answer('/tracks/2/stream', {
      status: 502,
      text: '<html><head><title>502 Bad Gateway</title></head><body>nginx</body></html>',
    })
    const video = fakeVideo()
    document.body.appendChild(video)
    const engine = createEngine(video, { id: 'a', file: 0 }, engineProbe(), fakeDeps(source, recorder))
    source.open()
    await settle()
    expect(engine.state(), 'a 502 HTML refusal was not an error').toBe('error')
    const failure = engine.failure()
    expect(failure?.kind, 'the 502 refusal was not the server').toBe('server')
    expect(failure?.status, 'the 502 refusal did not name the status').toBe(502)
    expect(failure?.detail, 'the HTML error page was shown as a detail').toBe(null)
    engine.destroy()
    document.body.removeChild(video)
  })
})

/**
 * The player rendered as the desktop app draws it: `shell` behind `DesktopPlayerContext`, or no provider
 * for a browser. Streams are answered the way `renderRemux` answers them, so a remux playback opens.
 */
async function renderInApp(
  shell?: DesktopPlayer,
  probe: MediaProbe = PROBE,
): Promise<{ container: HTMLElement; video: HTMLVideoElement; dialog: HTMLDialogElement }> {
  const recorder = fakeFetch()
  recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
  recorder.answer('/tracks/2/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
  vi.stubGlobal('fetch', recorder.fetch)
  const { client } = probeClient(probe)
  const player = <Player id="a" file={0} name="movie.mkv" client={client} onClose={() => {}} />
  const { container } = render(
    shell === undefined ? (
      player
    ) : (
      <DesktopPlayerContext.Provider value={shell}>{player}</DesktopPlayerContext.Provider>
    ),
  )
  await settle()
  const video = container.querySelector('video') as HTMLVideoElement
  const dialog = container.querySelector('dialog') as HTMLDialogElement
  return { container, video, dialog }
}

describe('open in player', () => {
  it('open in player is offered only in the app', async () => {
    // A browser has no shell to start a player with, so the control is not drawn at all.
    await renderInApp()
    expect(screen.queryByRole('button', { name: 'Open in player' })).toBeNull()
    cleanup()
    // In the app the way out to VLC or mpv is there.
    await renderInApp({ open: async () => 'Opening movie.mkv in VLC' })
    expect(screen.getByRole('button', { name: 'Open in player' })).not.toBeNull()
  })

  it('open in player hands the stream address to the shell', async () => {
    const calls: Array<[string, string]> = []
    const shell: DesktopPlayer = {
      open: async (url, title) => {
        calls.push([url, title])
        return 'Opening movie.mkv in VLC'
      },
    }
    const { video } = await renderInApp(shell)
    makeVideoPlayable(video)
    video.play()
    await settle()
    expect(video.paused, 'the test video was not playing before the click').toBe(false)
    fireEvent.click(screen.getByRole('button', { name: 'Open in player' }))
    await settle()
    // The address is the file-stream token fetched at the click, and the file is named for the player.
    expect(calls).toEqual([['/api/v1/stream/t?token=abc', 'movie.mkv']])
    // The in-page video yields to the shell's player.
    expect(video.paused, 'the in-page video kept playing after the open').toBe(true)
  })

  it("open in player shows the shell's refusal", async () => {
    const shell: DesktopPlayer = {
      open: () => Promise.reject('No media player found. Install VLC or mpv.'),
    }
    await renderInApp(shell)
    fireEvent.click(screen.getByRole('button', { name: 'Open in player' }))
    await settle()
    expect(screen.getByRole('alert').textContent).toBe('No media player found. Install VLC or mpv.')
  })

  it('failed playback offers open in player', async () => {
    const { video } = await renderInApp({ open: async () => 'Opening movie.mkv in VLC' })
    act(() => {
      setElementError(video, 'PIPELINE_ERROR_DECODE', true)
    })
    await settle()
    expect(
      screen.getByText('Playback failed: this system could not decode the h264 video.') !== null,
      'the failed player did not say why',
    ).toBe(true)
    // The way out is right there in the failure, beside its Download.
    expect(screen.getByRole('button', { name: 'Open in player' })).not.toBeNull()
  })

  it('open in player ignores a second click while opening', async () => {
    const calls: Array<[string, string]> = []
    // An `open` the shell has not answered yet: the answer arrives only when `release` is called, so
    // everything below happens while the shell is still working.
    let release = () => {}
    const shell: DesktopPlayer = {
      open: (url, title) =>
        new Promise<string>((done) => {
          calls.push([url, title])
          release = () => done('Opening movie.mkv in VLC')
        }),
    }
    await renderInApp(shell)
    const button = screen.getByRole('button', {
      name: 'Open in player',
    }) as HTMLButtonElement
    fireEvent.click(button)
    await settle()
    expect(calls.length, 'the first click did not ask the shell').toBe(1)
    expect(button.disabled, 'the button was not busy while the open was in flight').toBe(true)
    // Impatient, the person clicks again while VLC is being started: nothing is asked for twice.
    fireEvent.click(button)
    await settle()
    expect(calls.length, 'a second click while opening asked the shell again').toBe(1)
    release()
    await settle()
  })

  it('open in player pauses the video', async () => {
    const shell: DesktopPlayer = { open: async () => 'Opening movie.mkv in VLC' }
    const { video } = await renderInApp(shell)
    makeVideoPlayable(video)
    video.play()
    await settle()
    expect(video.paused, 'the test video was not playing before the click').toBe(false)
    fireEvent.click(screen.getByRole('button', { name: 'Open in player' }))
    await settle()
    // Two players on one file: the window's own picture stops as the shell's starts.
    expect(video.paused, 'the in-page video was still playing after the open').toBe(true)
  })

  it('unplayable file offers open in player', async () => {
    const hevc: MediaProbe = {
      ...PROBE,
      tracks: [track({ id: 1, kind: 'video', codec: 'hevc', mime_codecs: ['hvc1.1.6.L93.B8'] })],
    }
    await renderInApp({ open: async () => 'Opening movie.mkv in VLC' }, hevc)
    expect(
      screen.getByText('This browser cannot play hevc video.') !== null,
      'the unplayable screen did not say which codec it cannot play',
    ).toBe(true)
    // The screen that says the window cannot play this file is the screen that offers the way out.
    expect(screen.getByRole('button', { name: 'Open in player' })).not.toBeNull()
  })

  it('native video offers open in player', async () => {
    const native = await renderNative({ open: async () => 'Opening clip.webm in VLC' })
    try {
      // A file the browser plays by itself still has the shell's players beside it.
      const video = native.container.querySelector('video') as HTMLVideoElement
      expect(video.hasAttribute('controls'), 'the native path did not render').toBe(true)
      expect(screen.getByRole('button', { name: 'Open in player' })).not.toBeNull()
    } finally {
      native.restore()
    }
  })
})

describe('the desktop remux stream', () => {
  it('the_desktop_remux_request_carries_the_bearer_header_and_no_token_in_its_url', async () => {
    // The desktop engine lives at another address, and the media track stream reads no query
    // token: the remux fetch must carry the bearer token as a header, and the URL must not
    // smuggle it into the query where the server would ignore it.
    const recorder = fakeFetch()
    recorder.answer('/tracks/1/stream', () => ({ startMs: 0, body: () => new FakeBody() }))
    vi.stubGlobal('fetch', recorder.fetch)
    const connection = createConnection(
      { kind: 'bearer', base: 'http://127.0.0.1:5', token: 'desk' },
      recorder.fetch,
    )
    const { client } = probeClient()
    const desktop = {
      ...client,
      mediaStreamUrl: () => 'http://127.0.0.1:5/api/v1/media/x/0/tracks/1/stream?start_ms=0',
      mediaStreamHeaders: () => ({ authorization: 'Bearer desk' }),
    } as unknown as Api
    render(
      <ConnectionContext.Provider value={connection}>
        <Player id="a" file={0} name="movie.mkv" client={desktop} onClose={() => {}} />
      </ConnectionContext.Provider>,
    )
    await settle()
    const calls = recorder.callsFor('/tracks/1/stream')
    expect(calls.length, 'the desktop remux playback fetched no stream body').toBeGreaterThan(0)
    const first = calls[0]
    expect(
      first?.headers.get('authorization'),
      'the desktop remux fetch went out without its bearer header',
    ).toBe('Bearer desk')
    expect(first?.credentials, 'the desktop remux fetch rode cookies along').toBe('omit')
    expect(
      calls.some((call) => call.url.includes('token=')),
      'the desktop remux URL carried the token in its query',
    ).toBe(false)
  })
})

/**
 * What the fullscreen chrome tests start from: a remuxed player that has settled, the frame and
 * its bottom chrome overlay, and the three moves a browser makes. `play` is the element's `play`
 * event, the word the engine's listener reads for "playing" (the way the existing tests drive the
 * play state). `enter` and `leave` put the frame in and out of fullscreen the way a browser does:
 * `document.fullscreenElement` (stubbed with `Object.defineProperty`, starting null) plus the
 * `fullscreenchange` event. `restore` takes the stub back off. The tests run everything on fake
 * timers, so the chrome's own timer is scheduled on the clock they drive. `probe` is the file the
 * player is opened on; the default is the fixture's, and a test that needs a longer file (to seek
 * by a whole step without the end clamping it) hands one in.
 */
async function mountChromePlayer(
  wrap?: (player: ReactNode) => ReactNode,
  probe: MediaProbe = PROBE,
): Promise<{
  dialog: HTMLDialogElement
  video: HTMLVideoElement
  frame: HTMLElement
  bottom: HTMLElement
  play(): void
  enter(): void
  leave(): void
  restore(): void
}> {
  const t = await renderRemux(probe, undefined, wrap)
  const frame = t.container.querySelector('[data-player-frame]') as HTMLElement
  const bottom = t.container.querySelector('[data-player-chrome="bottom"]') as HTMLElement
  expect(frame, 'the player renders no [data-player-frame] element').not.toBeNull()
  expect(bottom, 'the remuxed player renders no [data-player-chrome="bottom"] element').not.toBeNull()
  Object.defineProperty(document, 'fullscreenElement', { value: null, configurable: true, writable: true })
  const putFullscreen = (element: HTMLElement | null): void => {
    Object.defineProperty(document, 'fullscreenElement', { value: element, configurable: true, writable: true })
    act(() => {
      document.dispatchEvent(new Event('fullscreenchange'))
    })
  }
  return {
    dialog: t.dialog,
    video: t.video,
    frame,
    bottom,
    play: (): void => {
      act(() => {
        t.video.dispatchEvent(new Event('play'))
      })
    },
    enter: () => putFullscreen(frame),
    leave: () => putFullscreen(null),
    restore: () => {
      delete (document as unknown as Record<string, unknown>).fullscreenElement
    },
  }
}

describe('the fullscreen chrome hides itself', () => {
  /** Advance the fake clock inside an act scope: the chrome's timer is a fake timer, and its
   *  `setChromeHidden` is an update that only the act scope flushes into the DOM. */
  async function advance(ms: number): Promise<void> {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ms)
    })
  }

  it('fullscreen_chrome_hides_after_the_timeout_while_playing', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      expect(h.frame.getAttribute('data-fullscreen'), 'the frame did not report fullscreen').toBe('true')
      await advance(CHROME_HIDE_MS - 1)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome hid before the timeout').toBeNull()
      await advance(1)
      expect(
        h.frame.getAttribute('data-chrome-hidden'),
        'the chrome is still shown after CHROME_HIDE_MS in fullscreen',
      ).toBe('true')
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('windowed_chrome_never_hides', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      await advance(CHROME_HIDE_MS + 1_000)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome hid outside fullscreen').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('paused_chrome_never_hides', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.enter()
      await advance(CHROME_HIDE_MS + 1_000)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome hid while paused').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('an_open_menu_keeps_the_chrome', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      fireEvent.click(screen.getByRole('button', { name: 'Audio' }))
      await advance(CHROME_HIDE_MS + 1_000)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome hid under an open menu').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('moving_the_pointer_shows_the_chrome_again', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      await advance(CHROME_HIDE_MS)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome did not hide in fullscreen').toBe('true')
      fireEvent.pointerMove(h.frame, { clientX: 10, clientY: 20 })
      expect(h.frame.getAttribute('data-chrome-hidden'), 'a pointer move did not bring the chrome back').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('a_pointer_event_with_unchanged_coordinates_is_not_activity', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      // The first move is the activity that starts the timer; the move at the same coordinates
      // below must not restart it.
      fireEvent.pointerMove(h.frame, { clientX: 100, clientY: 200 })
      await advance(1_500)
      fireEvent.pointerMove(h.frame, { clientX: 100, clientY: 200 })
      await advance(CHROME_HIDE_MS - 1_500 - 1)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome hid before the timeout').toBeNull()
      await advance(1)
      expect(
        h.frame.getAttribute('data-chrome-hidden'),
        'a move with the same coordinates kept the chrome',
      ).toBe('true')
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('a_key_press_shows_the_chrome_again', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      await advance(CHROME_HIDE_MS)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome did not hide in fullscreen').toBe('true')
      fireEvent.keyDown(h.dialog, { key: 'q' })
      expect(h.frame.getAttribute('data-chrome-hidden'), 'a key press did not bring the chrome back').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('enter_on_hidden_chrome_shows_it_without_clicking', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      await advance(CHROME_HIDE_MS)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome did not hide in fullscreen').toBe('true')
      const mute = screen.getByRole('button', { name: 'Mute' })
      mute.focus()
      // jsdom does not click a button on Enter by itself, so the prevention is what shows the
      // Enter was swallowed: `fireEvent` answers false when the default was prevented.
      const notPrevented = fireEvent.keyDown(mute, { key: 'Enter' })
      expect(notPrevented, 'Enter on hidden chrome was not swallowed').toBe(false)
      expect(
        h.frame.getAttribute('data-chrome-hidden'),
        'Enter on hidden chrome did not show the chrome',
      ).toBeNull()
      expect(h.video.muted, 'Enter on hidden chrome clicked the Mute button').toBe(false)
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('the_pointer_over_the_controls_keeps_them', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      fireEvent.pointerOver(h.bottom)
      await advance(CHROME_HIDE_MS + 1_000)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome hid under the pointer').toBeNull()
      // The pointer leaves: the chrome is no longer kept up, and it hides again.
      fireEvent.pointerOut(h.bottom)
      await advance(CHROME_HIDE_MS + 1_000)
      expect(
        h.frame.getAttribute('data-chrome-hidden'),
        'the chrome did not hide again after the pointer left',
      ).toBe('true')
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('leaving_fullscreen_shows_the_chrome', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      await advance(CHROME_HIDE_MS)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome did not hide in fullscreen').toBe('true')
      h.leave()
      expect(h.frame.getAttribute('data-fullscreen'), 'the frame still reports fullscreen').toBeNull()
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome stayed hidden after leaving fullscreen').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('the_seek_bar_has_its_own_row_in_fullscreen', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      const seek = screen.getByRole('slider', { name: 'Seek' }) as HTMLInputElement
      const windowed = seek.className.split(' ')
      expect(windowed, 'the seek bar had the full-row classes outside fullscreen').not.toContain('order-first')
      expect(windowed, 'the seek bar had the full-row classes outside fullscreen').not.toContain('flex-none')
      h.enter()
      const fullscreen = seek.className.split(' ')
      expect(fullscreen, 'the seek bar shares the row in fullscreen').toEqual(
        expect.arrayContaining(['order-first', 'w-full', 'flex-none']),
      )
      h.leave()
      expect(seek.className.split(' '), 'the seek bar kept the full-row classes after fullscreen').not.toContain(
        'order-first',
      )
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('pointer_moves_do_not_re_render_the_player_while_the_chrome_is_shown', async () => {
    // The pointer's rate is the player's rate on a slow TV box: with the chrome shown in
    // fullscreen, a move only restarts the hide timer through a ref, and the player does not
    // re-render for it at all.
    let commits = 0
    const h = await mountChromePlayer(
      (player) => (
        <Profiler
          id="player"
          onRender={() => {
            commits += 1
          }}
        >
          {player}
        </Profiler>
      ),
    )
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      // The baseline: the commits the mount, the play and the fullscreen entry made.
      const baseline = commits
      // 20 moves with changing coordinates, an advance between each: every one restarts the
      // timer, so the hide lands CHROME_HIDE_MS after the LAST move, not after the first.
      for (let i = 0; i < 20; i += 1) {
        fireEvent.pointerMove(h.frame, { clientX: 100 + i, clientY: 200 })
        await advance(500)
      }
      expect(commits - baseline, 'a pointer move re-rendered the player').toBe(0)
      // The last move was 2000 ms ago: its timer (CHROME_HIDE_MS out) has not run, while the one
      // the fullscreen entry or an earlier move started has.
      await advance(2_000)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the timer was not restarted by the last move').toBeNull()
      // One ms before the last move's timer (9500 + 3000 = 12500): still shown.
      await advance(499)
      expect(h.frame.getAttribute('data-chrome-hidden'), "the chrome hid before the last move's timer ran").toBeNull()
      await advance(1)
      expect(h.frame.getAttribute('data-chrome-hidden')).toBe('true')
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('windowed_pointer_moves_do_not_re_render_the_player', async () => {
    // Outside fullscreen nothing can hide: a move is nothing to do, and the player does not
    // re-render for it.
    let commits = 0
    const h = await mountChromePlayer(
      (player) => (
        <Profiler
          id="player"
          onRender={() => {
            commits += 1
          }}
        >
          {player}
        </Profiler>
      ),
    )
    vi.useFakeTimers()
    try {
      h.play()
      const baseline = commits
      for (let i = 0; i < 20; i += 1) {
        fireEvent.pointerMove(h.frame, { clientX: 100 + i, clientY: 200 })
        await advance(500)
      }
      expect(commits - baseline, 'a windowed pointer move re-rendered the player').toBe(0)
      // Windowed, the chrome never hides, and the moves start no timer either.
      await advance(CHROME_HIDE_MS + 1_000)
      expect(
        h.frame.getAttribute('data-chrome-hidden'),
        'the chrome hid outside fullscreen while the pointer moved',
      ).toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('a_failed_playback_keeps_the_chrome', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      act(() => {
        setElementError(h.video, 'PIPELINE_ERROR_DECODE', true)
      })
      await advance(CHROME_HIDE_MS + 1_000)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome hid over a failure').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('a_seek_drag_keeps_the_chrome', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    const seek = screen.getByRole('slider', { name: 'Seek' })
    try {
      h.play()
      h.enter()
      fireEvent.pointerDown(seek)
      await advance(CHROME_HIDE_MS + 1_000)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome hid during a seek drag').toBeNull()
    } finally {
      // Release the drag: `startDrag` put a `pointerup` listener on `window`, and it comes down
      // with the release.
      fireEvent.pointerUp(seek)
      vi.useRealTimers()
      h.restore()
    }
  })

  it('enter_on_shown_chrome_is_left_alone', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      // 2000 ms in, the entry's timer (CHROME_HIDE_MS out) is 1000 ms from firing.
      await advance(2_000)
      const mute = screen.getByRole('button', { name: 'Mute' })
      mute.focus()
      // The capture phase swallows Enter only while the chrome is hidden: with it shown, Enter is
      // the person's key, not defaultPrevented, and it does what it did before the chrome.
      const notPrevented = fireEvent.keyDown(mute, { key: 'Enter' })
      expect(notPrevented, 'Enter was swallowed while the chrome was shown').toBe(true)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'Enter on shown chrome hid it').toBeNull()
      // The Enter restarted the timer: 2000 ms after it - 1000 ms past the entry timer's old
      // fire time - the chrome is still shown, and it hides CHROME_HIDE_MS after the Enter.
      await advance(2_000)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'Enter on shown chrome did not restart the timer').toBeNull()
      await advance(CHROME_HIDE_MS - 2_000)
      expect(h.frame.getAttribute('data-chrome-hidden')).toBe('true')
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('pausing_with_a_key_right_after_leaving_the_controls_keeps_the_chrome', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      // The pointer rests over the bottom controls for four seconds: the chrome stays.
      fireEvent.pointerOver(h.bottom)
      await advance(4_000)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome hid under the resting pointer').toBeNull()
      // The pointer moves away to the middle of the video and the `k` key is pressed right
      // after: the `pointerleave`, the `pointermove` and the `keydown` each arm or restart the
      // timer through the ref, and the element's `pause` event and `setPaused(true)` arrive a
      // moment later. The timer the key armed must not survive the pause: the chrome hides only
      // while the keep-conditions still hold.
      fireEvent.pointerOut(h.bottom)
      fireEvent.pointerMove(h.frame, { clientX: 300, clientY: 200 })
      fireEvent.keyDown(h.dialog, { key: 'k' })
      act(() => {
        h.video.dispatchEvent(new Event('pause'))
      })
      await advance(CHROME_HIDE_MS + 1_000)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome hid while paused').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('an_activity_timer_armed_before_the_effect_is_not_orphaned', async () => {
    // The review found an orphaned timer in Chrome: a `bumpActivity` timer armed through the ref
    // between a render's commit and its passive effect, and the effect body arming its own over
    // it with nothing clearing the first. jsdom's `act` flushes the effects per event and a
    // continuous event's commit and passive effect run in one scheduler task, so that exact order
    // cannot be forced; the invariant is read back instead with a spy on the two timer calls: a
    // hide timer (delay `CHROME_HIDE_MS`) is live from the call that armed it until it fires or
    // is cleared, and across play, pointer moves, pause and play again at most one is ever live.
    const live = new Set<number>()
    let peak = 0
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    const fakeSetTimeout = window.setTimeout
    const fakeClearTimeout = window.clearTimeout
    vi.stubGlobal('setTimeout', (fn: () => void, ms?: number): number => {
      const id = fakeSetTimeout(() => {
        live.delete(id)
        fn()
      }, ms)
      if (ms === CHROME_HIDE_MS) {
        live.add(id)
        peak = Math.max(peak, live.size)
      }
      return id
    })
    vi.stubGlobal('clearTimeout', (id: number): void => {
      live.delete(id)
      fakeClearTimeout(id)
    })
    try {
      h.play()
      h.enter()
      // Pointer moves: each restarts the one live timer and never adds a second.
      fireEvent.pointerMove(h.frame, { clientX: 10, clientY: 20 })
      fireEvent.pointerMove(h.frame, { clientX: 30, clientY: 40 })
      fireEvent.pointerMove(h.frame, { clientX: 50, clientY: 60 })
      // Pause and play again: the effect's cleanup and its arm take the one timer down and up.
      act(() => {
        h.video.dispatchEvent(new Event('pause'))
      })
      act(() => {
        h.video.dispatchEvent(new Event('play'))
      })
      expect(peak, 'no hide timer was ever armed').toBeGreaterThan(0)
      expect(peak, 'two hide timers were live at once').toBeLessThanOrEqual(1)
    } finally {
      // The globals come off before the real timers go back on: the afterEach's
      // `unstubAllGlobals` would otherwise put the fake `setTimeout` back over the real one the
      // next test's settle needs.
      vi.unstubAllGlobals()
      vi.useRealTimers()
      h.restore()
    }
  })

  it('activity_right_after_the_timer_fires_shows_the_chrome', async () => {
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      // The timer fires and the activity lands in the same tick: the hide is queued and React
      // has not committed it when the move's handler runs, and the activity must still show the
      // chrome. A synchronous act with a raw dispatch: the timer fires inside it, the move's
      // handler runs before the act's flush commits the hide.
      act(() => {
        vi.advanceTimersByTime(CHROME_HIDE_MS)
        h.frame.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, clientX: 10, clientY: 20 }))
      })
      expect(h.frame.getAttribute('data-chrome-hidden'), 'activity in the same tick as the hide was lost').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })
})

describe('the player can be walked with a TV remote', () => {
  // The owner's TV feedback: "On tv its hard to navigate play controls since the up and down
  // buttons on remote control are automatically bound to volume controls, so you can't cycle
  // buttons on the player." A TV remote has a D-pad and OK, no Tab: with the focus on one of the
  // player's controls the arrows walk the controls, and with a pointer they stay the seek and
  // volume shortcuts. The modality is set with `setInputModalityForTest`: the watcher itself is
  // started once from `main.tsx`, and the player tests never start it, so every key below reads
  // the answer the test put there.

  /** The remuxed player mounted and settled, on the given input modality: `true` is the remote's
      keys, `false` the pointer. */
  async function mountWalkedPlayer(keys: boolean): Promise<HTMLVideoElement> {
    setInputModalityForTest(keys)
    const t = await renderRemux()
    return t.video
  }

  afterEach(() => {
    setInputModalityForTest(false)
  })

  const button = (name: string): HTMLButtonElement =>
    screen.getByRole('button', { name }) as HTMLButtonElement
  const slider = (name: string): HTMLInputElement =>
    screen.getByRole('slider', { name }) as HTMLInputElement

  it('arrow_right_moves_from_play_to_the_next_control', async () => {
    await mountWalkedPlayer(true)
    const play = button('Play')
    play.focus()
    fireEvent.keyDown(play, { key: 'ArrowRight' })
    expect(
      document.activeElement === button('Back 5 seconds'),
      'ArrowRight did not move the focus to the next control',
    ).toBe(true)
  })

  it('arrow_left_on_the_first_button_goes_to_the_seek_bar', async () => {
    await mountWalkedPlayer(true)
    const play = button('Play')
    play.focus()
    fireEvent.keyDown(play, { key: 'ArrowLeft' })
    expect(
      document.activeElement === slider('Seek'),
      'ArrowLeft on the first control did not reach the Seek bar',
    ).toBe(true)
  })

  it('arrow_left_past_a_disabled_first_control_reaches_the_seek_bar', async () => {
    await mountWalkedPlayer(true)
    // A failed backward walk always means the start of the row, whether the first control took
    // the focus or an earlier one is disabled or hidden: the walk ends at the Seek bar.
    const play = button('Play')
    play.disabled = true
    const back = button('Back 5 seconds')
    back.focus()
    fireEvent.keyDown(back, { key: 'ArrowLeft' })
    expect(
      document.activeElement === slider('Seek'),
      'ArrowLeft stopped before the Seek bar',
    ).toBe(true)
  })

  it('arrow_up_on_a_button_goes_to_the_seek_bar_and_leaves_the_volume_alone', async () => {
    const video = await mountWalkedPlayer(true)
    video.volume = 0.5
    const play = button('Play')
    play.focus()
    fireEvent.keyDown(play, { key: 'ArrowUp' })
    expect(
      document.activeElement === slider('Seek'),
      'ArrowUp on a focused control did not reach the Seek bar',
    ).toBe(true)
    expect(video.volume, 'ArrowUp on a focused control changed the volume').toBe(0.5)
  })

  it('arrow_down_on_a_button_leaves_the_volume_alone', async () => {
    const video = await mountWalkedPlayer(true)
    video.volume = 0.5
    const play = button('Play')
    play.focus()
    const notPrevented = fireEvent.keyDown(play, { key: 'ArrowDown' })
    expect(notPrevented, 'ArrowDown on a focused control was not prevented').toBe(false)
    expect(video.volume, 'ArrowDown on a focused control changed the volume').toBe(0.5)
    expect(document.activeElement === play, 'ArrowDown on a focused control moved the focus').toBe(true)
  })

  it('arrow_down_from_the_seek_bar_returns_to_the_last_control', async () => {
    await mountWalkedPlayer(true)
    const mute = button('Mute')
    mute.focus()
    const seek = slider('Seek')
    seek.focus()
    fireEvent.keyDown(seek, { key: 'ArrowDown' })
    expect(
      document.activeElement === mute,
      'ArrowDown from the Seek bar did not return to the last control',
    ).toBe(true)
  })

  it('arrow_down_from_the_seek_bar_skips_a_remembered_control_that_is_gone', async () => {
    await mountWalkedPlayer(true)
    // The remembered control can no longer take the focus - disabled or hidden since it held it:
    // the walk goes on to the Play control, and then to the first control that can take it.
    const mute = button('Mute')
    mute.focus()
    mute.disabled = true
    const seek = slider('Seek')
    seek.focus()
    fireEvent.keyDown(seek, { key: 'ArrowDown' })
    expect(
      document.activeElement === button('Play'),
      'ArrowDown from the Seek bar went nowhere',
    ).toBe(true)
  })

  it('arrow_up_from_the_seek_bar_reaches_close_and_does_not_seek', async () => {
    await mountWalkedPlayer(true)
    const seek = slider('Seek')
    seek.focus()
    const notPrevented = fireEvent.keyDown(seek, { key: 'ArrowUp' })
    expect(notPrevented, 'ArrowUp on the Seek bar was not prevented').toBe(false)
    expect(
      document.activeElement === button('Close player'),
      'ArrowUp on the Seek bar did not reach the Close button',
    ).toBe(true)
  })

  it('arrows_left_and_right_on_the_seek_bar_seek_by_the_seek_step', async () => {
    // A remote's D-pad: one press of right or left on the Seek bar moves the playhead a whole
    // SEEK_STEP - five seconds - in both modalities. The range input's own step of 0.1 s is a
    // tenth of what a press should move. The fixture's four-second file would clamp the step at
    // the end of the file, so the test runs on a longer one.
    setInputModalityForTest(true)
    const longProbe = { ...PROBE, duration_ms: 60_000 }
    const t = await renderRemux(longProbe)
    const video = t.video
    video.currentTime = 2
    const seek = slider('Seek')
    seek.focus()
    fireEvent.keyDown(seek, { key: 'ArrowRight' })
    expect(video.currentTime - 2, 'the Seek bar did not seek by SEEK_STEP').toBe(5)
    fireEvent.keyDown(seek, { key: 'ArrowLeft' })
    expect(video.currentTime - 7, 'the Seek bar did not seek back by SEEK_STEP').toBe(-5)
    // The same in pointer mode: the seek shortcuts are the mouse user's too.
    setInputModalityForTest(false)
    seek.focus()
    fireEvent.keyDown(seek, { key: 'ArrowRight' })
    expect(video.currentTime - 2, 'the Seek bar did not seek by SEEK_STEP for a mouse user').toBe(5)
  })

  it('arrows_left_and_right_on_the_volume_slider_move_the_focus', async () => {
    const video = await mountWalkedPlayer(true)
    const volume = slider('Volume')
    volume.focus()
    fireEvent.keyDown(volume, { key: 'ArrowRight' })
    expect(
      document.activeElement === button('Audio'),
      'the Volume slider kept ArrowRight for itself',
    ).toBe(true)
    volume.focus()
    fireEvent.keyDown(volume, { key: 'ArrowLeft' })
    expect(
      document.activeElement === button('Mute'),
      'the Volume slider kept ArrowLeft for itself',
    ).toBe(true)
    expect(video.volume, 'the Volume slider changed its own value').toBe(1)
  })

  it('a_control_that_cannot_take_the_focus_is_skipped', async () => {
    await mountWalkedPlayer(true)
    const back = button('Back 5 seconds')
    // The Volume slider at phone width is the real case of a control that cannot take the focus;
    // a disabled button is the same shape in a test: jsdom's `focus()` on it does not land, and
    // the walk goes on to the control after it.
    back.disabled = true
    const play = button('Play')
    play.focus()
    fireEvent.keyDown(play, { key: 'ArrowRight' })
    expect(
      document.activeElement === button('Forward 5 seconds'),
      'the focus stopped at a control that cannot take it',
    ).toBe(true)
  })

  it('with_a_pointer_the_arrows_stay_shortcuts_on_a_focused_button', async () => {
    const video = await mountWalkedPlayer(false)
    video.volume = 0.5
    const play = button('Play')
    play.focus()
    fireEvent.keyDown(play, { key: 'ArrowUp' })
    expect(video.volume, 'ArrowUp on a clicked button no longer changes the volume').toBeGreaterThan(0.5)
    expect(document.activeElement === play, 'the pointer press moved the focus').toBe(true)
  })

  it('after_a_click_the_arrows_stay_shortcuts_even_after_a_key_press', async () => {
    // The owner's mouse case: click Mute, then press ArrowUp - the volume rises and the focus
    // stays, right after the click. The real watcher runs here, as on the page: the click is a
    // pointerdown, and the arrows that follow are keydowns the watcher sees through the document -
    // and must not let them end pointer mode. Only Tab returns the page to key navigation.
    const t = await renderRemux()
    const video = t.video
    video.volume = 0.5
    const mute = button('Mute')
    mute.focus()
    const stop = watchInputModality()
    try {
      fireEvent.pointerDown(document.body)
      expect(lastInputWasKeyboard(), 'the click did not put the page in pointer mode').toBe(false)
      fireEvent.keyDown(mute, { key: 'ArrowUp' })
      expect(video.volume, 'the first arrow after a click did not raise the volume').toBeGreaterThan(0.5)
      fireEvent.keyDown(mute, { key: 'ArrowUp' })
      expect(video.volume, 'the second arrow after a click did not raise the volume again').toBeGreaterThan(0.6)
      expect(document.activeElement === mute, 'an arrow after a click moved the focus').toBe(true)
    } finally {
      stop()
    }
  })

  it('an_arrow_on_hidden_chrome_only_shows_it', async () => {
    setInputModalityForTest(true)
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      await act(async () => {
        await vi.advanceTimersByTimeAsync(CHROME_HIDE_MS)
      })
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome did not hide in fullscreen').toBe('true')
      const mute = button('Mute')
      mute.focus()
      const notPrevented = fireEvent.keyDown(mute, { key: 'ArrowRight' })
      expect(notPrevented, 'the arrow on hidden chrome was not swallowed').toBe(false)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the arrow on hidden chrome did not show it').toBeNull()
      expect(
        document.activeElement === mute,
        'an arrow moved the focus under hidden chrome',
      ).toBe(true)
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('a_mouse_users_arrow_on_hidden_chrome_still_seeks', async () => {
    // The controller's Chrome finding: under hidden chrome every arrow was swallowed, whatever the
    // modality, so a mouse user watching a film could not seek. The capture handler swallows an
    // arrow only when navigation would really take it; in pointer mode it does not, and the arrow
    // seeks by SEEK_STEP and shows the chrome.
    setInputModalityForTest(false)
    const h = await mountChromePlayer(undefined, { ...PROBE, duration_ms: 60_000 })
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      await act(async () => {
        await vi.advanceTimersByTimeAsync(CHROME_HIDE_MS)
      })
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome did not hide in fullscreen').toBe('true')
      h.video.currentTime = 2
      const seek = slider('Seek')
      seek.focus()
      fireEvent.keyDown(seek, { key: 'ArrowRight' })
      expect(h.video.currentTime - 2, 'an arrow was swallowed for a mouse user').toBe(5)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the arrow did not show the chrome').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('an_arrow_on_hidden_chrome_with_the_focus_on_the_video_still_acts', async () => {
    // An arrow off the controls - the focus on the video - is navigation's not to take, in any
    // modality: it seeks (the 'Seek forward' shortcut) and shows the chrome.
    setInputModalityForTest(true)
    const h = await mountChromePlayer(undefined, { ...PROBE, duration_ms: 60_000 })
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      await act(async () => {
        await vi.advanceTimersByTimeAsync(CHROME_HIDE_MS)
      })
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome did not hide in fullscreen').toBe('true')
      h.video.currentTime = 2
      fireEvent.keyDown(h.video, { key: 'ArrowRight' })
      expect(h.video.currentTime - 2, 'an arrow was swallowed off the controls').toBe(5)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the arrow did not show the chrome').toBeNull()
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('volume_up_on_the_slider_under_hidden_chrome_still_changes_the_volume', async () => {
    // Up and down on the Volume slider are the slider's own, under hidden chrome as everywhere:
    // the key is not swallowed, it reaches the input, and the volume changes.
    setInputModalityForTest(true)
    const h = await mountChromePlayer()
    vi.useFakeTimers()
    try {
      h.play()
      h.enter()
      const volume = slider('Volume')
      // Put the volume off its maximum through the slider's own commit, the way a drag or the
      // engine's own listener would: the player takes the value and the slider shows it.
      fireEvent.input(volume, { target: { value: '0.5' } })
      await act(async () => {
        await vi.advanceTimersByTimeAsync(CHROME_HIDE_MS)
      })
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the chrome did not hide in fullscreen').toBe('true')
      volume.focus()
      const notPrevented = fireEvent.keyDown(volume, { key: 'ArrowUp' })
      expect(notPrevented, 'the Volume slider lost its key under hidden chrome').toBe(true)
      expect(h.frame.getAttribute('data-chrome-hidden'), 'the arrow on the slider did not show the chrome').toBeNull()
      // jsdom does not step a range input on a key the way Chrome does, so the test runs the step
      // and the commit the browser would: the input moves by its `step` and the player takes the
      // value. The volume rises.
      volume.stepUp()
      fireEvent.input(volume, { target: { value: volume.value } })
      expect(h.video.volume, 'the Volume slider stopped changing the volume').toBeGreaterThan(0.5)
    } finally {
      vi.useRealTimers()
      h.restore()
    }
  })

  it('player_controls_show_a_focus_ring', async () => {
    await mountWalkedPlayer(true)
    for (const control of [button('Play'), button('Close player'), slider('Seek')]) {
      expect(control.className.split(' '), 'a player control has no focus ring').toContain('focus-visible:ring-2')
    }
  })
})
