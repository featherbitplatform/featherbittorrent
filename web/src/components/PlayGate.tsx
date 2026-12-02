/**
 * The gate in front of the player: it asks before playing the part of a file that is all there is.
 *
 * A paused torrent is not downloading, so the player can only show the pieces already on disk, and a
 * file that is not complete ends where the downloaded part does. That is worth one question, not a
 * refusal: the person may want to resume the download and watch the rest arrive, may want to watch
 * what is here, or may not have meant to play it at all. So this component decides once, when it
 * mounts, whether there is anything to ask. A paused torrent with an unfinished file starts in the
 * asking stage; everything else - a running torrent, a file already whole - starts in the playing
 * stage and never draws a dialog. The decision is the state's initial value on purpose: the list
 * refreshes every second, and Resume flips `paused`, so a decision read from the props on every
 * render would either bring the question back over a player that is already open or close a player
 * the person is watching.
 *
 * The question is the same dialog `ConfirmDelete` draws, built the same way: a modal `<dialog>` that
 * is mounted only while it is open, Escape and the close X answered through the same guarded
 * `onClose`, and the Cancel button holding the initial focus. `Resume and play` is the only answer
 * that speaks to the server, and it speaks once: a refusal keeps the question up with the server's
 * own words in it, because a question that vanished on a failed resume would read as a resume that
 * worked. While the resume is on the wire all three buttons and the X go quiet together, and Escape
 * with them, since the request they would walk away from has not been answered yet.
 *
 * @module components/PlayGate
 */
import { useRef, useState } from 'react'
import { X } from 'lucide-react'
import { errorMessage } from '../api/client'
import type { Api } from '../api/client'
import { displaySafe } from '../format'
import { MODAL_DIALOG, useModalDialog } from '../modal'
import Player from '../player/Player'
import Banner from './Banner'
import Button from './Button'

/** What the question says, in one sentence: why the picture stops, and what resuming would do. */
const ASK_COPY =
  'This file has not finished downloading and the torrent is paused, so the player can only show the part that is already here. Resume the download so the rest arrives while it plays?'

export interface PlayGateProps {
  /** The torrent. */
  id: string
  /** The file's index in the torrent's file list. */
  file: number
  /** The file's path, as the server gave it. */
  name: string
  client: Api
  /** The torrent is paused right now. */
  paused: boolean
  /** The file is not fully downloaded (`downloaded < len`). */
  incomplete: boolean
  /** The player was closed, or the question was cancelled. */
  onClose(): void
}

/** Which of the two stages the gate is in. Chosen once, on mount, and never from the props again. */
type Stage = 'asking' | 'playing'

export default function PlayGate({
  id,
  file,
  name,
  client,
  paused,
  incomplete,
  onClose,
}: PlayGateProps) {
  // The lazy initialiser is the decision: it runs on the first render only, so a later refresh that
  // flips `paused` cannot bring the question back over an open player, and cannot close one either.
  const [stage, setStage] = useState<Stage>(() =>
    paused && incomplete ? 'asking' : 'playing',
  )

  if (stage === 'asking') {
    return (
      <Ask
        id={id}
        name={name}
        client={client}
        onClose={onClose}
        onPlay={() => {
          setStage('playing')
        }}
      />
    )
  }
  // The key keeps the player on this one file: a gate that is handed another file is another gate,
  // as `DetailPane` keys it, so the player starts from scratch for the file it was opened on.
  return (
    <Player
      key={`${id}:${file}`}
      id={id}
      file={file}
      name={name}
      client={client}
      onClose={onClose}
    />
  )
}

/**
 * The question itself. It is not exported: the gate is the only way in, so nothing else can put the
 * question on screen without the player behind it.
 */
function Ask({
  id,
  name,
  client,
  onClose,
  onPlay,
}: {
  id: string
  name: string
  client: Api
  onClose(): void
  onPlay(): void
}) {
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  // The guard against a second press in the same tick, on a ref: `busy` is set by the first press
  // but not yet painted for the second, and two resumes of one torrent would be two requests.
  const submittingRef = useRef(false)

  // Escape and the close X answer the way Cancel does: not at all while the resume is on its way.
  function requestClose(): void {
    if (submittingRef.current) return
    onClose()
  }

  const { ref, onKeyDown } = useModalDialog(requestClose, '[data-cancel]')

  async function resumeAndPlay(): Promise<void> {
    if (submittingRef.current || busy) return
    submittingRef.current = true
    setBusy(true)
    setError(null)
    try {
      await client.resume(id)
    } catch (cause) {
      // The question keeps its place and answers with the server's own words: "the question closed"
      // and "the torrent is downloading again" are not the same claim.
      setError(errorMessage(cause))
      submittingRef.current = false
      setBusy(false)
      return
    }
    // The resume landed: the question goes and the player opens in its place. A gate the parent
    // unmounted while the resume was on the wire still sent it, and this late call does nothing:
    // that is intended, because the person asked for the resume and there is no longer a place to
    // open the player.
    onPlay()
  }

  return (
    <dialog
      ref={ref}
      onKeyDown={onKeyDown}
      aria-labelledby="play-gate-title"
      className={`w-[min(460px,calc(100vw-32px))] rounded-overlay border border-rule bg-raised text-body shadow-[0_24px_64px_rgba(0,0,0,0.5)] backdrop:bg-canvas/72 ${MODAL_DIALOG}`}
    >
      <div className="flex items-start justify-between gap-3 border-b border-ink-700 px-5.5 py-4.5">
        <h2 id="play-gate-title" className="text-[16px] font-semibold text-strong">
          Torrent is paused
        </h2>
        <button
          type="button"
          aria-label="Close"
          disabled={busy}
          onClick={requestClose}
          className="-mr-2 flex h-9 w-9 flex-none cursor-pointer items-center justify-center rounded-control text-muted hover:bg-ink-700 hover:text-strong disabled:cursor-default disabled:opacity-55"
        >
          <X className="h-4.5 w-4.5" aria-hidden="true" />
        </button>
      </div>

      <div className="flex flex-col gap-2 px-5.5 py-5">
        <p className="break-all font-mono text-[13px] text-strong">{displaySafe(name)}</p>
        <p className="text-[13px]">{ASK_COPY}</p>
        {error !== null && <Banner tone="danger">{error}</Banner>}
      </div>

      {/* Three answers on one line down to a 320 px phone: below 400 px the row and the buttons
          tighten so the last one is not clipped by the dialog's own edge. */}
      <div className="flex flex-nowrap items-center justify-end gap-2.5 max-[400px]:gap-1.5 border-t border-ink-700 px-5.5 py-4">
        <Button
          data-cancel
          variant="secondary"
          className="whitespace-nowrap max-[400px]:px-2"
          onClick={requestClose}
          disabled={busy}
        >
          Cancel
        </Button>
        <Button
          variant="secondary"
          className="whitespace-nowrap max-[400px]:px-2"
          disabled={busy}
          onClick={onPlay}
        >
          Play anyway
        </Button>
        <Button
          variant="primary"
          className="whitespace-nowrap max-[400px]:px-2"
          disabled={busy}
          onClick={() => {
            void resumeAndPlay()
          }}
        >
          Resume and play
        </Button>
      </div>
    </dialog>
  )
}
