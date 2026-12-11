// @vitest-environment jsdom
/**
 * The hook that places a menu, against the boxes a test stands in for: jsdom lays nothing out,
 * so every rect, every natural size and the viewport itself are given by the test, the way the
 * brief says. The three rules it checks: the placement is relative to the wrapper (the menu is
 * `position: absolute` inside it, never `position: fixed`), a clipping ancestor bounds the menu,
 * and the menu is measured again when the window resizes.
 *
 * @module useMenuFit.test
 */
import { act, cleanup, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { useRef } from 'react'
import { useMenuFit } from './useMenuFit'

/** A box in viewport coordinates, as a test gives it. */
interface Stub {
  left: number
  top: number
  right: number
  bottom: number
}

/** The rect a stubbed element reports: the whole `DOMRect`, so the hook reads it as Chrome's. */
function toRect(stub: Stub): DOMRect {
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

/**
 * Give an element the rect a test names for it. The closure reads the stub object, so a test
 * that mutates the stub moves the element, the way a resize would move it in a browser.
 */
function stubRect(element: HTMLElement, stub: Stub): void {
  element.getBoundingClientRect = (): DOMRect => toRect(stub)
}

/** The viewport the tests run in, mutable so a test can resize it. */
const viewport: Stub = { left: 0, top: 0, right: 1024, bottom: 768 }

beforeEach(() => {
  viewport.right = 1024
  viewport.bottom = 768
  // jsdom reports 0 for the layout properties: the document element's client size stands in for
  // the viewport the hook bounds the menu with, and an element's own size comes from the
  // `data-natural-width` / `data-natural-height` attributes a test gives it. The vertical border
  // (`offsetHeight - clientHeight`) is zero in these stubs, so the natural height is the
  // `scrollHeight` the hook reads.
  Object.defineProperty(document.documentElement, 'clientWidth', {
    configurable: true,
    get: () => viewport.right - viewport.left,
  })
  Object.defineProperty(document.documentElement, 'clientHeight', {
    configurable: true,
    get: () => viewport.bottom - viewport.top,
  })
  Object.defineProperty(HTMLElement.prototype, 'offsetWidth', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.dataset.naturalWidth ?? 0)
    },
  })
  Object.defineProperty(HTMLElement.prototype, 'offsetHeight', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.dataset.naturalHeight ?? 0)
    },
  })
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.dataset.naturalHeight ?? 0)
    },
  })
  Object.defineProperty(HTMLElement.prototype, 'scrollHeight', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.dataset.naturalHeight ?? 0)
    },
  })
})

afterEach(cleanup)

/**
 * The menu under test: an optional clipping ancestor, the wrapper (`position: relative`, the
 * menu's containing box), the anchor button inside it, and the menu itself while open, 300 by
 * 120 natural. The hook prefers `below` with `start` alignment here.
 */
function Harness({ open, clipping = false }: { open: boolean; clipping?: boolean }) {
  const wrapperRef = useRef<HTMLDivElement>(null)
  const anchorRef = useRef<HTMLButtonElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const clipRef = useRef<HTMLDivElement>(null)
  const style = useMenuFit(open, wrapperRef, anchorRef, menuRef, {
    side: 'below',
    align: 'start',
  })
  return (
    <div ref={clipRef} data-testid="clip" style={clipping ? { overflow: 'hidden' } : undefined}>
      <div ref={wrapperRef} data-testid="wrapper" style={{ position: 'relative' }}>
        <button ref={anchorRef} data-testid="anchor" type="button">
          anchor
        </button>
        {open && (
          <div
            ref={menuRef}
            data-testid="menu"
            data-natural-width="300"
            data-natural-height="120"
            style={style}
          >
            menu
          </div>
        )}
      </div>
    </div>
  )
}

describe('useMenuFit', () => {
  it('the_menu_is_placed_relative_to_its_wrapper', () => {
    const { rerender } = render(<Harness open={false} />)
    const wrapper: Stub = { left: 100, top: 200, right: 400, bottom: 240 }
    const anchor: Stub = { left: 120, top: 220, right: 200, bottom: 240 }
    stubRect(screen.getByTestId('wrapper'), wrapper)
    stubRect(screen.getByTestId('anchor'), anchor)
    rerender(<Harness open={true} />)
    const menu = screen.getByTestId('menu')
    // Nothing clips, so the bounds are the 1024 by 768 viewport; the room below the button is
    // 768 - 8 - (240 + 4) = 516 and the menu is 120 tall, so it opens below at start
    // alignment: viewport left 120 (the button's left), top 244 (the button's bottom + the
    // gap). The menu is `position: absolute` inside the wrapper at left 100, top 200, so its
    // style reads left 20 and top 44: relative to the wrapper, never to the viewport.
    expect(menu.style.visibility, 'the menu stayed hidden after it was placed').toBe('')
    expect(menu.style.left, "the menu's left is not relative to the wrapper").toBe('20px')
    expect(menu.style.top, "the menu's top is not relative to the wrapper").toBe('44px')
    expect(menu.style.maxWidth, 'the menu did not take the bounds width').toBe('1008px')
    expect(menu.style.maxHeight, 'the menu did not take the room of its side').toBe('516px')
  })

  it('an_overflow_hidden_ancestor_bounds_the_menu', () => {
    const { rerender } = render(<Harness open={false} clipping />)
    const clip: Stub = { left: 0, top: 0, right: 400, bottom: 768 }
    const wrapper: Stub = { left: 100, top: 200, right: 700, bottom: 240 }
    const anchor: Stub = { left: 350, top: 220, right: 430, bottom: 240 }
    stubRect(screen.getByTestId('clip'), clip)
    stubRect(screen.getByTestId('wrapper'), wrapper)
    stubRect(screen.getByTestId('anchor'), anchor)
    rerender(<Harness open={true} clipping />)
    const menu = screen.getByTestId('menu')
    // The clipping ancestor is 400 wide and the button sits at left 350: a 300-wide menu at the
    // button would reach 650, past the ancestor's edge though the 1024-wide viewport takes it.
    // The bounds are the ancestor's, so the menu moves left to keep its margin: the clamp's
    // upper end is 400 - 8 - 300 = 92, i.e. -8 relative to the wrapper at left 100.
    const menuLeft = parseFloat(menu.style.left) + wrapper.left
    expect(
      menuLeft >= clip.left + 8 && menuLeft + 300 <= clip.right - 8,
      'the menu leaves its clipping ancestor',
    ).toBe(true)
    expect(menu.style.left, 'the menu was not clamped into its clipping ancestor').toBe('-8px')
  })

  it('the_menu_is_measured_again_when_the_window_resizes', () => {
    const { rerender } = render(<Harness open={false} />)
    const wrapper: Stub = { left: 100, top: 200, right: 400, bottom: 240 }
    const anchor: Stub = { left: 120, top: 220, right: 200, bottom: 240 }
    stubRect(screen.getByTestId('wrapper'), wrapper)
    stubRect(screen.getByTestId('anchor'), anchor)
    rerender(<Harness open={true} />)
    const menu = screen.getByTestId('menu')
    expect(menu.style.left, 'the menu was not placed before the resize').toBe('20px')
    // The window keeps its size and the button moves to the right edge: the menu is measured
    // again and moves with it, clamped to the room's right end (1024 - 8 - 300 = 716, i.e. 616
    // relative to the wrapper at left 100).
    anchor.left = 900
    anchor.right = 980
    act(() => {
      window.dispatchEvent(new Event('resize'))
    })
    expect(menu.style.left, 'the menu was not measured again when the window resized').toBe(
      '616px',
    )
  })
})