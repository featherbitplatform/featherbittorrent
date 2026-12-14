/**
 * The question the page asks once per server: whether to check GitHub for a newer version.
 *
 * When the settings answer has `updates.check: null` nobody has ever answered on this server, and
 * the design says the page asks once. {@link UpdateQuestionHost} is mounted by the Torrents screen
 * - the level that renders the header - reads the settings once after sign-in, and shows the
 * question while no other dialog is open and the player is not in full screen: the blocking dialogs
 * are the page's own and most of them are not this screen's state, so the host watches the DOM
 * (`dialog[open]` and the Fullscreen API) instead of being handed a list. The watch runs only while
 * there is a question still to show: installed when the answer says `check: null` and the question
 * has not opened, removed the moment it does, and never installed on an older server or an answered
 * one - so the once-a-second table never pays for a question that is already over.
 *
 * It is not shown on the sign-in screen (the host lives in the workspace) and not while Settings
 * covers the page (the screen hands it `hidden`, which only delays the opening, like the other two
 * conditions). Once the question has opened it stays on screen until it is answered or walked away
 * from: a dialog that opens later does not unmount it, so that dialog's opener is still in the
 * document when it closes. After an answer the page uses the returned settings, and the question
 * is never asked twice in one page load.
 *
 * The dialog is the desktop first-close question's own: the same classes, the same
 * {@link useModalDialog} hook, the close X, Escape and the two buttons, so a keyboard and a TV
 * remote work the same way here as everywhere else. `Check automatically` saves `true`; `Not now`,
 * Escape and the X save `false`. A failed save keeps the dialog open and shows the server's reason;
 * a second Escape or X then closes it without saving, so a server that cannot save never traps the
 * person - the question comes back on the next load. Arrow Left and Arrow Right move between the
 * two buttons through the `Dialogs` key group, the way the detail tabs and the menus answer them.
 *
 * @module components/UpdateQuestion
 */
import { useEffect, useRef, useState } from 'react'
import type { KeyboardEvent } from 'react'
import { X } from 'lucide-react'
import { errorMessage } from '../api/client'
import type { Api } from '../api/client'
import { useConnection } from '../connection'
import { matches } from '../keys'
import { MODAL_DIALOG, useModalDialog } from '../modal'
import Banner from './Banner'
import Button from './Button'

/** Whether a modal other than the question's own is open, or the document is in full screen (the player). */
function anotherDialogIsOpen(): boolean {
  if (document.querySelector('dialog[open]:not([data-update-question])') !== null) return true
  // `fullscreenElement` is `undefined`, not `null`, where the Fullscreen API is missing (a test
  // jsdom, iPhone Safari): both read as no full screen.
  return document.fullscreenElement != null
}

export interface UpdateQuestionHostProps {
  /** The client to read the settings through and to save the answer with. Defaults to the connection's. */
  client?: Api
  /** Settings covers the page: a modal inside a hidden subtree still blocks every click unseen, so the question waits. */
  hidden?: boolean
}

/** Asks the update question once per page load, over the settings the server answered. */
export function UpdateQuestionHost({ client: given, hidden = false }: UpdateQuestionHostProps) {
  const connection = useConnection()
  const client = given ?? connection.api
  // The settings answered `check: null`: there is a question to ask. Set once, with the wait
  // conditions read at the same moment, and never again in this page load.
  const [want, setWant] = useState(false)
  // The question has opened. Once it has, it stays on screen until it is answered or walked away
  // from: a dialog that opens later does not unmount it.
  const [shown, setShown] = useState(false)
  // The answer is in: saved, or the person walked away from it.
  const [answered, setAnswered] = useState(false)
  // Something else holds the screen: another dialog open, or the document in full screen. Kept
  // current by the observer below only while there is a question still to show.
  const [blocked, setBlocked] = useState(false)
  // Asked once per page load: a person who walks away from the question, or a server that could not
  // save the answer, is not asked again in this load. The question comes back on the next one.
  const asked = useRef(false)

  useEffect(() => {
    let cancelled = false
    client.settings().then(
      (all) => {
        if (cancelled) return
        const updates = all?.updates
        // An answer without the `updates` section is a server without the feature: no question, no
        // section and no dot. `check: null` is the server that never got an answer.
        if (updates !== undefined && updates !== null && updates.check === null && !asked.current) {
          asked.current = true
          // The wait conditions are read once now, with the question's decision, so a dialog open
          // at this moment holds the question even before the observer below is watching.
          setBlocked(anotherDialogIsOpen())
          setWant(true)
        }
      },
      () => {
        // A settings read that failed asks nothing; the next load asks again.
      },
    )
    return () => {
      cancelled = true
    }
  }, [client])

  // The question opens the moment nothing else holds the screen; once `shown`, the condition holds
  // whatever happens to the screen afterwards.
  const showQuestion = want && !answered && !hidden && (shown || !blocked)
  // The watch runs only while there is a question still to show.
  const watching = want && !answered && !shown

  // The opening is this component's own state, set while rendering: the commit that mounts the
  // dialog already carries `shown`, so the watch below is never installed for a question that
  // opened at once, and a dialog opening in the same moment cannot unmount it again.
  if (showQuestion && !shown) setShown(true)

  useEffect(() => {
    if (!watching) return
    const recompute = (): void => setBlocked(anotherDialogIsOpen())
    // The current state first: a dialog that closed between the answer and this effect must not
    // leave the question waiting on a screen that is already free.
    recompute()
    const observer = new MutationObserver(recompute)
    observer.observe(document.documentElement, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['open'],
    })
    document.addEventListener('fullscreenchange', recompute)
    return () => {
      observer.disconnect()
      document.removeEventListener('fullscreenchange', recompute)
    }
  }, [watching])

  if (!showQuestion) return null
  return <UpdateQuestion client={client} onDone={() => setAnswered(true)} />
}

export interface UpdateQuestionProps {
  client: Api
  /** The question is over: an answer was saved, or the person walked away from it without one. */
  onDone(): void
}

/** Asks what to do about updates and saves the answer through `PUT /api/v1/settings/updates`. */
export function UpdateQuestion({ client, onDone }: UpdateQuestionProps) {
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const submittingRef = useRef(false)
  const notNowRef = useRef<HTMLButtonElement>(null)
  const checkRef = useRef<HTMLButtonElement>(null)

  /** Escape and the close X: `Not now`, or - after a save the server refused - simply away. */
  function requestClose(): void {
    if (submittingRef.current) return
    if (error !== null) {
      onDone()
      return
    }
    void choose(false)
  }

  const { ref, onKeyDown } = useModalDialog(requestClose, '[data-default]')

  async function choose(check: boolean): Promise<void> {
    if (submittingRef.current) return
    submittingRef.current = true
    setBusy(true)
    setError(null)
    try {
      await client.saveUpdates(check)
      submittingRef.current = false
      setBusy(false)
      onDone()
    } catch (cause) {
      // The dialog stays open with the server's own words, and the buttons come back: a second
      // press retries, and a second Escape or X walks away without saving.
      setError(errorMessage(cause))
      submittingRef.current = false
      setBusy(false)
    }
  }

  function onDialogKeyDown(event: KeyboardEvent<HTMLDialogElement>): void {
    onKeyDown(event)
    const target = event.target
    if (!(target instanceof HTMLElement)) return
    // Only the two choices answer the arrows, the way the detail tabs' arrows belong to the tabs:
    // an arrow on the close X is that button's, not the dialog's. With two buttons both directions
    // move to the other one, which is what a TV remote's arrows need.
    const other =
      target === notNowRef.current ? checkRef.current : target === checkRef.current ? notNowRef.current : null
    if (other === null) return
    if (!matches('Dialogs', 'Next choice', event) && !matches('Dialogs', 'Previous choice', event)) return
    event.preventDefault()
    other.focus()
  }

  return (
    <dialog
      ref={ref}
      data-update-question
      onKeyDown={onDialogKeyDown}
      aria-labelledby="update-question-title"
      aria-describedby="update-question-note"
      className={`w-[min(460px,calc(100vw-32px))] rounded-overlay border border-rule bg-raised text-body shadow-[0_24px_64px_rgba(0,0,0,0.5)] backdrop:bg-canvas/72 ${MODAL_DIALOG}`}
    >
      <div className="flex items-start justify-between gap-3 border-b border-ink-700 px-5.5 py-4.5">
        <h2 id="update-question-title" className="text-[16px] font-semibold text-strong">
          Check for updates?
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
        <p id="update-question-note" className="text-[13px]">
          featherbittorrent can ask GitHub once a day for a newer version and tell you in Settings
          when one is out. Nothing is downloaded or installed. You can change this later in Settings.
        </p>
        {error !== null && <Banner tone="danger">{error}</Banner>}
      </div>

      <div className="flex flex-wrap items-center justify-end gap-2.5 border-t border-ink-700 px-5.5 py-4">
        <Button ref={notNowRef} variant="secondary" data-default disabled={busy} onClick={() => void choose(false)}>
          Not now
        </Button>
        <Button ref={checkRef} disabled={busy} onClick={() => void choose(true)}>
          Check automatically
        </Button>
      </div>
    </dialog>
  )
}