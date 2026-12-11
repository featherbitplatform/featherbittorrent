// @vitest-environment jsdom
/**
 * The input modality watcher: whether the person is driving with keys or with a pointer. The
 * answer starts TRUE (a TV remote never presses a pointer); a `pointerdown` sets it FALSE; a
 * `keydown` of `Tab` sets it TRUE; no other key changes it. Every case drives the real events -
 * `keydown` and `pointerdown` on the document, the way the browser hands them over - and reads
 * the answer back the way the player's handlers read it.
 *
 * @module inputModality.test
 */
import { fireEvent } from '@testing-library/dom'
import { afterEach, describe, expect, it } from 'vitest'
import { lastInputWasKeyboard, setInputModalityForTest, watchInputModality } from './inputModality'

afterEach(() => {
  setInputModalityForTest(true)
})

describe('the input modality', () => {
  it('the_answer_starts_as_keyboard', () => {
    const stop = watchInputModality()
    try {
      expect(lastInputWasKeyboard(), 'the answer before any input is not keyboard').toBe(true)
      fireEvent.keyDown(document.body, { key: 'a' })
      expect(lastInputWasKeyboard(), 'a key press did not keep the answer keyboard').toBe(true)
    } finally {
      stop()
    }
  })

  it('a_pointer_press_means_pointer', () => {
    const stop = watchInputModality()
    try {
      expect(lastInputWasKeyboard(), 'the answer before any input is not keyboard').toBe(true)
      fireEvent.pointerDown(document.body)
      expect(lastInputWasKeyboard(), 'a pointer press did not mean pointer').toBe(false)
    } finally {
      stop()
    }
  })

  it('tab_returns_to_keyboard', () => {
    const stop = watchInputModality()
    try {
      fireEvent.pointerDown(document.body)
      expect(lastInputWasKeyboard(), 'a pointer press did not mean pointer').toBe(false)
      fireEvent.keyDown(document.body, { key: 'Tab' })
      expect(lastInputWasKeyboard(), 'Tab did not return the answer to keyboard').toBe(true)
    } finally {
      stop()
    }
  })

  it('an_arrow_key_does_not_end_pointer_mode', () => {
    const stop = watchInputModality()
    try {
      fireEvent.pointerDown(document.body)
      expect(lastInputWasKeyboard(), 'a pointer press did not mean pointer').toBe(false)
      for (const key of ['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight']) {
        fireEvent.keyDown(document.body, { key })
        expect(lastInputWasKeyboard(), 'an arrow key ended pointer mode').toBe(false)
      }
      for (const key of ['Enter', ' ', 'a']) {
        fireEvent.keyDown(document.body, { key })
        expect(lastInputWasKeyboard(), 'a key other than Tab ended pointer mode').toBe(false)
      }
    } finally {
      stop()
    }
  })

  it('the_answer_is_ready_for_the_same_key_press', () => {
    const stop = watchInputModality()
    try {
      setInputModalityForTest(false)
      const host = document.createElement('div')
      const child = document.createElement('button')
      host.appendChild(child)
      document.body.appendChild(host)
      const seen: boolean[] = []
      // The bubble-phase listener on the child element: the document's capture listener has
      // already run for this very Tab press, so the answer is ready when the child reads it -
      // the very first Tab is already keyboard for the whole press.
      child.addEventListener('keydown', () => {
        seen.push(lastInputWasKeyboard())
      })
      fireEvent.keyDown(child, { key: 'Tab' })
      expect(seen, 'the answer was not ready for the same key press').toEqual([true])
      host.remove()
    } finally {
      stop()
    }
  })
})