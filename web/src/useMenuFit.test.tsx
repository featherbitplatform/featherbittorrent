// @vitest-environment jsdom
/**
 * The hook that places a menu, against the boxes a test stands in for: jsdom lays nothing out,
 * so every rect, every natural size and the viewport itself are given by the test, the way the
 * brief says. The rules it checks: the placement is relative to the wrapper (the menu is
 * `position: absolute` inside it, never `position: fixed`); a clipping ancestor bounds the
 * menu; the menu is measured again when the window resizes, fullscreen changes, or its own
 * options change; a fractional natural width is rounded up to whole pixels; the menu is placed
 * and visible before the open's effects run (opening is a discrete update, React flushes the
 * passive effects of that commit before it renders the placement, and Chrome refuses to focus
 * a hidden element); a reopened menu is hidden until it is measured again; the height is
 * measured at the width the menu will have; the minimum width never beats the room and a long
 * option never widens the menu past its own maximum; and closing takes the listeners and both
 * observers down.
 *
 * Every stub the file puts on `HTMLElement.prototype` or on the document element is captured
 * before it goes on and restored after the test, so a test's own stub of one of them (the
 * wrapped-height test re-stubs `scrollHeight`) cannot leak into the next.
 *
 * @module useMenuFit.test
 */
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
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

/** The layout properties the file stands in for go on over a captured original and come off
 *  after the test: `captureAndStub` captures, `restore` puts every one back. */
let captured: Array<[object, string, PropertyDescriptor | undefined]> = []

/** Capture the original of `name` on `target`, then put the stub on. */
function captureAndStub(
  target: object,
  name: string,
  descriptor: PropertyDescriptor,
): void {
  captured.push([target, name, Object.getOwnPropertyDescriptor(target, name)])
  Object.defineProperty(target, name, descriptor)
}

/** Put every captured original back (an absent original means the stub was an own property:
 *  it comes off by deletion, and the prototype chain answers again). The walk runs in reverse:
 *  a property stubbed twice in one test goes back to the original, not to the first stub. */
function restore(): void {
  for (const [target, name, descriptor] of [...captured].reverse()) {
    if (descriptor === undefined) {
      delete (target as Record<string, unknown>)[name]
    } else {
      Object.defineProperty(target, name, descriptor)
    }
  }
  captured = []
}

beforeEach(() => {
  viewport.right = 1024
  viewport.bottom = 768
  recorded.length = 0
  // jsdom reports 0 for the layout properties: the document element's client size stands in for
  // the viewport the hook bounds the menu with, and an element's own size comes from the
  // `data-natural-width` / `data-natural-height` attributes a test gives it. The vertical
  // border (`offsetHeight - clientHeight`) is zero in these stubs, so the natural height is
  // the `scrollHeight` the hook reads. The natural width comes from the menu's own rect: the
  // prototype getter below answers from the `data-rect-width` attribute, and the elements a
  // test stubs with `stubRect` keep their own rect (an own property shadows the prototype).
  captureAndStub(document.documentElement, 'clientWidth', {
    configurable: true,
    get: () => viewport.right - viewport.left,
  })
  captureAndStub(document.documentElement, 'clientHeight', {
    configurable: true,
    get: () => viewport.bottom - viewport.top,
  })
  captureAndStub(HTMLElement.prototype, 'getBoundingClientRect', {
    configurable: true,
    writable: true,
    value(this: HTMLElement): DOMRect {
      return toRect({ left: 0, top: 0, right: Number(this.dataset.rectWidth ?? 0), bottom: 0 })
    },
  })
  captureAndStub(HTMLElement.prototype, 'offsetWidth', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.dataset.naturalWidth ?? 0)
    },
  })
  captureAndStub(HTMLElement.prototype, 'offsetHeight', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.dataset.naturalHeight ?? 0)
    },
  })
  captureAndStub(HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.dataset.naturalHeight ?? 0)
    },
  })
  captureAndStub(HTMLElement.prototype, 'scrollHeight', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.dataset.naturalHeight ?? 0)
    },
  })
})

afterEach(() => {
  cleanup()
  restore()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

/** What the open's effects saw: `dom` is the menu's own style at the moment the passive open
 *  effect runs (the layout effect has placed it by then), `captured` is the style the hook
 *  returned on the open render - what the menu was committed with, before any effect ran. */
interface Recorded {
  dom: string
  captured: string
}

const recorded: Recorded[] = []

/**
 * The menu under test: an optional clipping ancestor, the wrapper (`position: relative`, the
 * menu's containing box), the anchor button inside it (clicking it opens and closes the menu,
 * the way a real button does: a discrete event, the way Chrome gets one), and the menu itself
 * while open. The menu's natural size comes from the `data-natural-width` /
 * `data-natural-height` attributes, and its measured rect width from `data-rect-width`.
 */
function Harness({
  clipping = false,
  prefer = { side: 'below' as const, align: 'start' as const },
  natural = { width: 300, height: 120 },
}: {
  clipping?: boolean
  prefer?: {
    side: 'above' | 'below'
    align: 'start' | 'end'
    minWidth?: number
    maxWidth?: number
  }
  natural?: { width: number; height: number }
}) {
  const [open, setOpen] = useState(false)
  const wrapperRef = useRef<HTMLDivElement>(null)
  const anchorRef = useRef<HTMLButtonElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const clipRef = useRef<HTMLDivElement>(null)
  const style = useMenuFit(open, wrapperRef, anchorRef, menuRef, prefer)
  // The latest committed style: the open effect reads it to record what the menu was committed
  // with. A layout effect (not the render) keeps it honest: at the moment the passive open
  // effect runs, it holds the style of the commit the effect belongs to.
  const styleRef = useRef(style)
  useLayoutEffect(() => {
    styleRef.current = style
  })
  useEffect(() => {
    if (!open) return
    recorded.push({
      dom: menuRef.current?.style.visibility ?? '',
      captured: styleRef.current.visibility ?? '',
    })
  }, [open, menuRef, styleRef])
  return (
    <div ref={clipRef} data-testid="clip" style={clipping ? { overflow: 'hidden' } : undefined}>
      <div ref={wrapperRef} data-testid="wrapper" style={{ position: 'relative' }}>
        <button
          ref={anchorRef}
          data-testid="anchor"
          type="button"
          onClick={() => setOpen((was) => !was)}
        >
          anchor
        </button>
        {open && (
          <div
            ref={menuRef}
            data-testid="menu"
            data-natural-width={String(natural.width)}
            data-natural-height={String(natural.height)}
            data-rect-width={String(natural.width)}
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
    render(<Harness />)
    const wrapper: Stub = { left: 100, top: 200, right: 400, bottom: 240 }
    const anchor: Stub = { left: 120, top: 220, right: 200, bottom: 240 }
    stubRect(screen.getByTestId('wrapper'), wrapper)
    stubRect(screen.getByTestId('anchor'), anchor)
    fireEvent.click(screen.getByTestId('anchor'))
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
    render(<Harness clipping />)
    const clip: Stub = { left: 0, top: 0, right: 400, bottom: 768 }
    const wrapper: Stub = { left: 100, top: 200, right: 700, bottom: 240 }
    const anchor: Stub = { left: 350, top: 220, right: 430, bottom: 240 }
    stubRect(screen.getByTestId('clip'), clip)
    stubRect(screen.getByTestId('wrapper'), wrapper)
    stubRect(screen.getByTestId('anchor'), anchor)
    fireEvent.click(screen.getByTestId('anchor'))
    const menu = screen.getByTestId('menu')
    // The clipping ancestor is 400 wide and the button sits at left 350: a 300-wide menu at
    // the button would reach 650, past the ancestor's edge though the 1024-wide viewport takes
    // it. The bounds are the ancestor's, so the menu moves left to keep its margin: the
    // clamp's upper end is 400 - 8 - 300 = 92, i.e. -8 relative to the wrapper at left 100.
    const menuLeft = parseFloat(menu.style.left) + wrapper.left
    expect(
      menuLeft >= clip.left + 8 && menuLeft + 300 <= clip.right - 8,
      'the menu leaves its clipping ancestor',
    ).toBe(true)
    expect(menu.style.left, 'the menu was not clamped into its clipping ancestor').toBe('-8px')
  })

  it('the_menu_is_measured_again_when_the_window_resizes', () => {
    render(<Harness />)
    const wrapper: Stub = { left: 100, top: 200, right: 400, bottom: 240 }
    const anchor: Stub = { left: 120, top: 220, right: 200, bottom: 240 }
    stubRect(screen.getByTestId('wrapper'), wrapper)
    stubRect(screen.getByTestId('anchor'), anchor)
    fireEvent.click(screen.getByTestId('anchor'))
    const menu = screen.getByTestId('menu')
    expect(menu.style.left, 'the menu was not placed before the resize').toBe('20px')
    // The window keeps its size and the button moves to the right edge: the menu is measured
    // again and moves with it, clamped to the room's right end (1024 - 8 - 300 = 716, i.e.
    // 616 relative to the wrapper at left 100).
    anchor.left = 900
    anchor.right = 980
    act(() => {
      window.dispatchEvent(new Event('resize'))
    })
    expect(menu.style.left, 'the menu was not measured again when the window resized').toBe(
      '616px',
    )
  })

  it('the_menu_is_visible_before_passive_effects_run', () => {
    render(<Harness />)
    stubRect(screen.getByTestId('wrapper'), { left: 100, top: 200, right: 400, bottom: 240 })
    stubRect(screen.getByTestId('anchor'), { left: 120, top: 220, right: 200, bottom: 240 })
    // A real click: opening is a discrete update, and React flushes the passive effects of
    // that commit before it renders the placement the layout effect scheduled. The recording
    // effect above runs in that window, and what it finds is what Chrome's focus would find.
    fireEvent.click(screen.getByTestId('anchor'))
    expect(recorded.length, 'the open effect never ran').toBe(1)
    expect(recorded[0]?.dom, 'the menu was still hidden when the open effects ran').not.toBe(
      'hidden',
    )
  })

  it('a_reopened_menu_is_hidden_until_measured_again', () => {
    render(<Harness />)
    stubRect(screen.getByTestId('wrapper'), { left: 100, top: 200, right: 400, bottom: 240 })
    stubRect(screen.getByTestId('anchor'), { left: 120, top: 220, right: 200, bottom: 240 })
    const anchor = screen.getByTestId('anchor')
    fireEvent.click(anchor)
    expect(screen.getByTestId('menu'), 'the first open did not open the menu').toBeTruthy()
    // Close and open again: the second open must be committed hidden (the placement died with
    // the first close) and measured again, never starting from the first open's placement.
    fireEvent.click(anchor)
    expect(screen.queryByTestId('menu'), 'the close did not close the menu').toBeNull()
    fireEvent.click(anchor)
    expect(recorded.length, 'the reopen did not run the open effect').toBe(2)
    expect(recorded[1]?.captured, 'a reopened menu started from its old placement').toBe(
      'hidden',
    )
    expect(
      screen.getByTestId('menu').style.left,
      'the reopened menu was not measured again',
    ).toBe('20px')
  })

  it('the_height_is_measured_at_the_width_the_menu_will_have', () => {
    // The scrollHeight answer depends on the width the menu will have: unwrapped (unset or
    // max-content) 100, wrapped at a narrower width 300. The room is narrower than the
    // content's own width, so the menu wraps and its height is the wrapped one.
    captureAndStub(HTMLElement.prototype, 'scrollHeight', {
      configurable: true,
      get(this: HTMLElement): number {
        const width = this.style.width
        if (width === '' || width === 'max-content') return 100
        const px = parseFloat(width)
        const natural = Number(this.dataset.naturalWidth ?? 0)
        return Number.isFinite(px) && px < natural ? 300 : 100
      },
    })
    render(<Harness clipping prefer={{ side: 'above', align: 'start' }} />)
    const clip: Stub = { left: 0, top: 0, right: 200, bottom: 768 }
    const wrapper: Stub = { left: 0, top: 360, right: 200, bottom: 400 }
    const anchor: Stub = { left: 50, top: 380, right: 150, bottom: 400 }
    stubRect(screen.getByTestId('clip'), clip)
    stubRect(screen.getByTestId('wrapper'), wrapper)
    stubRect(screen.getByTestId('anchor'), anchor)
    fireEvent.click(screen.getByTestId('anchor'))
    const menu = screen.getByTestId('menu')
    // The room is 200 wide: the menu takes 200 - 2 * 8 = 184, wraps, and is 300 tall at that
    // width; an above menu ends the gap above the button, at 380 - 4 - 300 = 76 in the
    // viewport, i.e. 76 - 360 relative to the wrapper.
    expect(menu.style.width, 'the menu did not take the width the room allows').toBe('184px')
    expect(parseFloat(menu.style.top) + wrapper.top, 'the menu was measured at its unwrapped height').toBe(
      380 - 4 - 300,
    )
  })

  it('a_menu_never_keeps_a_minimum_wider_than_the_room', () => {
    render(
      <Harness clipping prefer={{ side: 'below', align: 'start', minWidth: 176 }} />,
    )
    const clip: Stub = { left: 0, top: 0, right: 100, bottom: 768 }
    const wrapper: Stub = { left: 10, top: 200, right: 90, bottom: 240 }
    const anchor: Stub = { left: 20, top: 220, right: 60, bottom: 240 }
    stubRect(screen.getByTestId('clip'), clip)
    stubRect(screen.getByTestId('wrapper'), wrapper)
    stubRect(screen.getByTestId('anchor'), anchor)
    fireEvent.click(screen.getByTestId('anchor'))
    const menu = screen.getByTestId('menu')
    // A CSS minimum beats max-width: a 176 px minimum in an 84 px room (100 - 2 * 8) would be
    // cut off again, so the style's minimum is the room's, not the caller's.
    expect(menu.style.minWidth, 'the minimum width beat the bounds').toBe('84px')
  })

  it('a_long_option_widens_the_menu_up_to_its_own_maximum', () => {
    render(
      <Harness
        prefer={{ side: 'below', align: 'start', minWidth: 176, maxWidth: 320 }}
        natural={{ width: 500, height: 120 }}
      />,
    )
    stubRect(screen.getByTestId('wrapper'), { left: 100, top: 200, right: 400, bottom: 240 })
    stubRect(screen.getByTestId('anchor'), { left: 120, top: 220, right: 200, bottom: 240 })
    fireEvent.click(screen.getByTestId('anchor'))
    const menu = screen.getByTestId('menu')
    // A long option: the content's own width (500) is wider than the maximum the caller names
    // (320). The menu widens to 320 and the option wraps past it; it never takes 500.
    expect(menu.style.width, 'the menu ignored its own maximum width').toBe('320px')
  })

  it('the_menu_is_measured_again_on_fullscreenchange', () => {
    render(<Harness />)
    const wrapper: Stub = { left: 100, top: 200, right: 400, bottom: 240 }
    const anchor: Stub = { left: 120, top: 220, right: 200, bottom: 240 }
    stubRect(screen.getByTestId('wrapper'), wrapper)
    stubRect(screen.getByTestId('anchor'), anchor)
    fireEvent.click(screen.getByTestId('anchor'))
    const menu = screen.getByTestId('menu')
    expect(menu.style.left, 'the menu was not placed before fullscreen').toBe('20px')
    // Going fullscreen moves the button to the right edge: the menu is measured again and
    // moves with it, clamped as the resize would clamp it (716, i.e. 616 from the wrapper).
    anchor.left = 900
    anchor.right = 980
    act(() => {
      document.dispatchEvent(new Event('fullscreenchange'))
    })
    expect(menu.style.left, 'the menu was not measured again on fullscreenchange').toBe('616px')
  })

  it('the_menu_is_measured_again_when_its_options_change', async () => {
    render(<Harness />)
    const wrapper: Stub = { left: 100, top: 200, right: 400, bottom: 240 }
    const anchor: Stub = { left: 120, top: 220, right: 200, bottom: 240 }
    stubRect(screen.getByTestId('wrapper'), wrapper)
    stubRect(screen.getByTestId('anchor'), anchor)
    fireEvent.click(screen.getByTestId('anchor'))
    const menu = screen.getByTestId('menu')
    expect(menu.style.left, 'the menu was not placed before its options changed').toBe('20px')
    // The options change to longer names and the button moves to the right edge. The width is
    // fixed in px, so the menu's own size does not move with the option list and the
    // ResizeObserver stays quiet: the content's change is what wakes the hook. The menu is
    // measured again and moves with the button, clamped to the room's right end (716, i.e. 616
    // relative to the wrapper at left 100).
    anchor.left = 900
    anchor.right = 980
    await act(async () => {
      menu.appendChild(document.createElement('li'))
    })
    expect(menu.style.left, 'a changed option list was not measured again').toBe('616px')
  })

  it('a_fractional_natural_width_is_rounded_up', () => {
    // A max-content width of 175.6 px: the whole-pixel width is its ceiling, 176. Rounding it
    // down (as an integer `offsetWidth` does) would make the menu narrower than the text, and
    // the last word would wrap in a menu that never wrapped before.
    render(<Harness natural={{ width: 175.6, height: 120 }} />)
    stubRect(screen.getByTestId('wrapper'), { left: 100, top: 200, right: 400, bottom: 240 })
    stubRect(screen.getByTestId('anchor'), { left: 120, top: 220, right: 200, bottom: 240 })
    fireEvent.click(screen.getByTestId('anchor'))
    const menu = screen.getByTestId('menu')
    expect(menu.style.width, 'the natural width was rounded down').toBe('176px')
  })

  it('closing_removes_the_listeners_and_the_observer', () => {
    // jsdom has no `ResizeObserver`: the stand-ins record what they watch, with what options,
    // and whether they were taken down, so the hook's observers are observable.
    const observers: FakeResizeObserver[] = []
    class FakeResizeObserver {
      readonly observed: HTMLElement[] = []
      disconnected = false
      observe(element: HTMLElement): void {
        this.observed.push(element)
      }
      unobserve(): void {
        // The tests read the list back; there is nothing to do.
      }
      disconnect(): void {
        this.disconnected = true
      }
      constructor(callback: ResizeObserverCallback) {
        void callback
        observers.push(this)
      }
    }
    const contentObservers: FakeMutationObserver[] = []
    class FakeMutationObserver {
      readonly observed: HTMLElement[] = []
      options: MutationObserverInit | undefined
      disconnected = false
      observe(element: HTMLElement, options?: MutationObserverInit): void {
        this.observed.push(element)
        this.options = options
      }
      disconnect(): void {
        this.disconnected = true
      }
      takeRecords(): MutationRecord[] {
        return []
      }
      constructor(callback: MutationCallback) {
        void callback
        contentObservers.push(this)
      }
    }
    vi.stubGlobal('ResizeObserver', FakeResizeObserver)
    vi.stubGlobal('MutationObserver', FakeMutationObserver)
    const addWindow = vi.spyOn(window, 'addEventListener')
    const removeWindow = vi.spyOn(window, 'removeEventListener')
    const addDocument = vi.spyOn(document, 'addEventListener')
    const removeDocument = vi.spyOn(document, 'removeEventListener')
    render(<Harness />)
    stubRect(screen.getByTestId('wrapper'), { left: 100, top: 200, right: 400, bottom: 240 })
    stubRect(screen.getByTestId('anchor'), { left: 120, top: 220, right: 200, bottom: 240 })
    fireEvent.click(screen.getByTestId('anchor'))
    const menu = screen.getByTestId('menu')
    expect(observers.length, 'the hook made no ResizeObserver').toBe(1)
    expect(observers[0]?.observed, 'the observer does not watch the menu').toEqual([menu])
    expect(contentObservers.length, 'the hook made no MutationObserver').toBe(1)
    expect(contentObservers[0]?.observed, 'the content observer does not watch the menu').toEqual([
      menu,
    ])
    // Attributes are not watched: the hook's own style writes are attributes, and they must
    // not wake the observer.
    expect(contentObservers[0]?.options, 'the content observer watches the wrong changes').toEqual({
      childList: true,
      subtree: true,
      characterData: true,
    })
    const resizeHandler = addWindow.mock.calls.find(([type]) => type === 'resize')?.[1]
    expect(resizeHandler, 'the hook did not listen to the window resize').toBeInstanceOf(Function)
    const fullscreenHandler = addDocument.mock.calls.find(
      ([type]) => type === 'fullscreenchange',
    )?.[1]
    expect(fullscreenHandler, 'the hook did not listen to fullscreenchange').toBeInstanceOf(Function)
    // Close: every listener and both observers come down, the same handlers taken off.
    fireEvent.click(screen.getByTestId('anchor'))
    expect(screen.queryByTestId('menu'), 'the close did not close the menu').toBeNull()
    expect(
      removeWindow.mock.calls.some(
        ([type, handler]) => type === 'resize' && handler === resizeHandler,
      ),
      'closing left the window resize listener on',
    ).toBe(true)
    expect(
      removeDocument.mock.calls.some(
        ([type, handler]) => type === 'fullscreenchange' && handler === fullscreenHandler,
      ),
      'closing left the fullscreenchange listener on',
    ).toBe(true)
    expect(observers[0]?.disconnected, 'closing left the observer running').toBe(true)
    expect(contentObservers[0]?.disconnected, 'closing left the content observer running').toBe(
      true,
    )
  })
})