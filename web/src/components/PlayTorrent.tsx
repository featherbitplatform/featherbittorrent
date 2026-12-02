/**
 * From "play this torrent" to the player, with one question in between when there is a choice.
 *
 * The row's Play button knows the torrent's id and nothing else, and the file list it needs is not
 * in the list the table draws. So this component asks for the file list once, on mount, and decides
 * from `playableFiles`: one video plays at once, several are offered as a choice, none says so and
 * closes. The numbers are read fresh rather than reused from the hook that put the button on the
 * row, because `downloaded` is what decides whether the gate asks before playing an unfinished file
 * of a paused torrent, and that is a fact about this moment rather than about the moment the button
 * appeared.
 *
 * While that read is on the wire the component holds the page with a modal dialog rather than
 * rendering nothing: on a slow server the page would otherwise stay interactive, and the detail
 * pane's own Play could open a second player on top of the one this torrent is about to open. The
 * dialog is invisible for the first 400 ms, so a server that answers at once shows no flash, and
 * after that it says what it is waiting for. Cancel and Escape give up: the parent is told to close
 * and the answer that lands afterwards is ignored.
 *
 * Everything here ends in `PlayGate` and never in `Player` directly, so the paused-torrent question
 * is the one question both ways of playing a file ask. The gate reads `paused` when it mounts, so a
 * torrent that resumes while the chooser is up still asks about the file the person picked.
 *
 * The chooser is the same dialog `ConfirmDelete` draws: a modal `<dialog>` mounted only while it is
 * open, Escape and the close X answered through the same `onClose`, Cancel in the footer, and the
 * focus starting on the first file rather than on Cancel, because choosing a file is what the
 * dialog is for. Each file is one full-width button named `Play <path>`, so a screen reader hears
 * the file it plays and not just "button"; the path is remote text and goes through `displaySafe`
 * before it is drawn or named.
 *
 * @module components/PlayTorrent
 */
import { useEffect, useRef, useState } from 'react'
import { Play, X } from 'lucide-react'
import { errorMessage } from '../api/client'
import type { Api, FileInfo } from '../api/client'
import { displaySafe, formatBytes, formatPercent } from '../format'
import { MODAL_DIALOG, useModalDialog } from '../modal'
import { playableFiles } from '../playable'
import Button from './Button'
import PlayGate from './PlayGate'

/** What a torrent with nothing to play says. One sentence, said the same way in the banner and to
 * whoever is listening to the page. */
const NOTHING_TO_PLAY_COPY = 'This torrent has no file the player can open.'

/** How long a file list may take before the holding dialog says what it is waiting for. */
const SLOW_READ_MS = 400

export interface PlayTorrentProps {
  id: string
  /** The torrent's name, for the chooser's first line. */
  name: string
  client: Api
  /** The torrent is paused right now (handed on to the gate). */
  paused: boolean
  /** Closed: cancelled, nothing to play, or the player was closed. */
  onClose(): void
  /** A refusal or "nothing to play", in words for the screen's banner. */
  onError(message: string): void
}

/** Where the component is: reading the file list, offering a choice, or playing one file. */
type Stage =
  | { phase: 'loading' }
  | { phase: 'choosing'; files: FileInfo[] }
  | { phase: 'playing'; file: FileInfo }

export default function PlayTorrent({ id, name, client, paused, onClose, onError }: PlayTorrentProps) {
  const [stage, setStage] = useState<Stage>({ phase: 'loading' })
  // Whether the person gave up while the read was on the wire. The parent unmounts this component
  // when it closes, but the test, and the one tick before React commits, keep it mounted: an answer
  // that lands after Cancel must still open nothing.
  const abandoned = useRef(false)
  // The two callbacks as refs: they are the screen's own arrows, a new function every second, and
  // the read below must happen once per torrent rather than once per render.
  const onCloseRef = useRef(onClose)
  const onErrorRef = useRef(onError)
  useEffect(() => {
    onCloseRef.current = onClose
    onErrorRef.current = onError
  }, [onClose, onError])

  useEffect(() => {
    // Unmounting must not call back: a screen that closed this while the file list was on the wire
    // would otherwise get a banner about a torrent nobody is playing.
    let live = true
    // Reading the answer is part of the request: a value the server should not have sent, one that
    // throws while it is read, ends the dialog with the reason like a refusal does rather than
    // leaving the pending dialog up over nothing.
    void client
      .files(id)
      .then((files) => playableFiles(files))
      .then(
        (playable) => {
          if (!live || abandoned.current) return
          if (playable.length === 0) {
            onErrorRef.current(NOTHING_TO_PLAY_COPY)
            onCloseRef.current()
            return
          }
          if (playable.length === 1) {
            setStage({ phase: 'playing', file: playable[0] })
            return
          }
          setStage({ phase: 'choosing', files: playable })
        },
        (cause: unknown) => {
          if (!live || abandoned.current) return
          onErrorRef.current(errorMessage(cause))
          onCloseRef.current()
        },
      )
    return () => {
      live = false
    }
  }, [client, id])

  if (stage.phase === 'loading') {
    return (
      <Loading
        onClose={() => {
          abandoned.current = true
          onClose()
        }}
      />
    )
  }

  if (stage.phase === 'playing') {
    const file = stage.file
    return (
      <PlayGate
        id={id}
        file={file.index}
        name={file.path}
        client={client}
        paused={paused}
        incomplete={file.downloaded < file.len}
        onClose={onClose}
      />
    )
  }

  return (
    <Chooser
      name={name}
      files={stage.files}
      onPick={(file) => {
        setStage({ phase: 'playing', file })
      }}
      onClose={onClose}
    />
  )
}

/**
 * The page held while the file list is read. It is invisible for the first 400 ms and then says
 * what it is waiting for: a server that answers at once should not flash a dialog, and a slow one
 * should not look like a page that ignored the press.
 */
function Loading({ onClose }: { onClose(): void }) {
  const [slow, setSlow] = useState(false)
  const cancelRef = useRef<HTMLButtonElement>(null)
  const { ref, onKeyDown } = useModalDialog(onClose)
  useEffect(() => {
    const timer = setTimeout(() => {
      setSlow(true)
    }, SLOW_READ_MS)
    return () => {
      clearTimeout(timer)
    }
  }, [])
  // The dialog opens with nothing to focus, so the focus stays on the page (the dialog itself in a
  // browser, `body` in a test). When Cancel appears, take it from there: a keyboard left on an
  // inert page cannot reach the one control the dialog has.
  useEffect(() => {
    if (!slow) return
    const active = document.activeElement
    if (active === null || active === document.body || active === ref.current) {
      cancelRef.current?.focus()
    }
  }, [slow, ref])

  return (
    <dialog
      ref={ref}
      onKeyDown={onKeyDown}
      aria-label="Opening the player"
      aria-busy="true"
      className={`w-[min(360px,calc(100vw-32px))] rounded-overlay border border-rule bg-raised text-body shadow-[0_24px_64px_rgba(0,0,0,0.5)] ${slow ? '' : 'opacity-0 backdrop:bg-transparent'} ${MODAL_DIALOG}`}
    >
      {slow && (
        <div className="flex items-center justify-between gap-4 px-5 py-4">
          <span className="text-[13px]">Reading the file list</span>
          <Button ref={cancelRef} data-cancel variant="secondary" onClick={onClose}>
            Cancel
          </Button>
        </div>
      )}
    </dialog>
  )
}

/**
 * The choice itself. It is not exported: `PlayTorrent` is the only way in, so nothing else can put
 * the list of files on screen without the player behind it.
 */
function Chooser({
  name,
  files,
  onPick,
  onClose,
}: {
  name: string
  files: FileInfo[]
  onPick(file: FileInfo): void
  onClose(): void
}) {
  // The first file, not Cancel: the keyboard lands on the thing the dialog is asking about.
  const { ref, onKeyDown } = useModalDialog(onClose, '[data-file]')

  return (
    <dialog
      ref={ref}
      onKeyDown={onKeyDown}
      aria-labelledby="play-torrent-title"
      className={`w-[min(560px,calc(100vw-32px))] rounded-overlay border border-rule bg-raised text-body shadow-[0_24px_64px_rgba(0,0,0,0.5)] backdrop:bg-canvas/72 ${MODAL_DIALOG}`}
    >
      <div className="flex items-start justify-between gap-3 border-b border-ink-700 px-5.5 py-4.5">
        <h2 id="play-torrent-title" className="text-[16px] font-semibold text-strong">
          Choose a file to play
        </h2>
        <button
          type="button"
          aria-label="Close"
          onClick={onClose}
          className="-mr-2 flex h-9 w-9 flex-none cursor-pointer items-center justify-center rounded-control text-muted hover:bg-ink-700 hover:text-strong"
        >
          <X className="h-4.5 w-4.5" aria-hidden="true" />
        </button>
      </div>

      <div className="flex flex-col gap-2 px-5.5 py-4">
        <p className="break-all font-mono text-[13px] text-strong">{displaySafe(name)}</p>
        {/* Every playable file is drawn at once, with no windowing: it is one render of plain
            buttons inside a scroll box, not the per-second table, so the cost is bounded by the
            torrent's own file count and paid once. */}
        <ul className="max-h-[min(50dvh,420px)] overflow-y-auto">
          {files.map((file) => {
            const path = displaySafe(file.path)
            // The same share the Files tab draws for the row: an empty file counts as whole, so it
            // reads 100 % rather than NaN.
            const fraction = file.len === 0 ? 1 : file.downloaded / file.len
            return (
              <li key={file.index}>
                <button
                  type="button"
                  data-file={file.index}
                  aria-label={`Play ${path}`}
                  title={path}
                  onClick={() => {
                    onPick(file)
                  }}
                  className="flex min-h-11 w-full cursor-pointer items-center gap-3 rounded-control px-3 text-left hover:bg-ink-700"
                >
                  <Play className="h-4 w-4 flex-none text-muted" aria-hidden="true" />
                  <span className="min-w-0 flex-1 truncate text-[13px] text-body">{path}</span>
                  <span className="flex-none font-mono text-xs text-muted">
                    {formatBytes(file.len)}
                  </span>
                  <span className="w-11 flex-none text-right font-mono text-xs text-muted">
                    {formatPercent(fraction)}
                  </span>
                </button>
              </li>
            )
          })}
        </ul>
      </div>

      <div className="flex items-center justify-end gap-2.5 border-t border-ink-700 px-5.5 py-4">
        <Button data-cancel variant="secondary" onClick={onClose}>
          Cancel
        </Button>
      </div>
    </dialog>
  )
}
