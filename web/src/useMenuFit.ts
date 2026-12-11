/**
 * The hook that places a pop-up menu: the reading of the real boxes behind `menuFit.ts`.
 *
 * A menu is `position: absolute` inside a `relative` wrapper, so the hook places it relative to
 * that wrapper, never with `position: fixed` (an ancestor with a transform would move a fixed
 * box). While the menu is closed, or before its first measurement, it is in the tree for one
 * layout pass, invisible, and then placed: no flash at a wrong place. The measurement runs in a
 * layout effect, so a `setState` inside it re-renders before the paint and before the passive
 * effects: the menu is placed before the person sees it, and before a focus effect that lands
 * inside it runs.
 *
 * The room is measured live: a window resize, a change of fullscreen, and the option list
 * itself changing while the menu is open (a `ResizeObserver` on the menu) all re-measure it,
 * and every listener and the observer come down on close and unmount.
 *
 * @module useMenuFit
 */
import { useCallback, useEffect, useLayoutEffect, useState } from 'react'
import type { CSSProperties, RefObject } from 'react'
import { fitMenu } from './menuFit'
import type { Box } from './menuFit'

/** A measured placement: where the menu goes relative to its wrapper, and how big it may get. */
interface Placement {
  left: number
  top: number
  maxWidth: number
  maxHeight: number
}

/**
 * The style while the menu is closed or before its first measurement: in the tree for one
 * layout pass, invisible. A stable object, so the DOM does not see a new style every render.
 */
const HIDDEN: CSSProperties = { visibility: 'hidden' }

/**
 * The box a menu must stay inside: the viewport, intersected with the rect of every ancestor of
 * `element` (up to but not including `document.documentElement`) that clips, meaning one whose
 * computed overflow on either axis is not `visible`. `document.body` is skipped: it is the
 * viewport's stand-in here, and clipping the menu to the body would only ever repeat the
 * viewport's own bound.
 */
export function menuBounds(element: HTMLElement): Box {
  let bounds: Box = {
    left: 0,
    top: 0,
    right: document.documentElement.clientWidth,
    bottom: document.documentElement.clientHeight,
  }
  let ancestor = element.parentElement
  while (ancestor !== null && ancestor !== document.documentElement) {
    if (ancestor !== document.body) {
      const style = window.getComputedStyle(ancestor)
      if (style.overflowX !== 'visible' || style.overflowY !== 'visible') {
        const rect = ancestor.getBoundingClientRect()
        bounds = {
          left: Math.max(bounds.left, rect.left),
          top: Math.max(bounds.top, rect.top),
          right: Math.min(bounds.right, rect.right),
          bottom: Math.min(bounds.bottom, rect.bottom),
        }
      }
    }
    ancestor = ancestor.parentElement
  }
  return bounds
}

/**
 * The placement of an open menu, as a style to hand the menu element (which stays
 * `position: absolute` inside its `relative` wrapper).
 *
 * - `open`: whether the menu is open.
 * - `wrapperRef`: the `relative` element both the button and the menu are in; the style is
 *   relative to it.
 * - `anchorRef`: the button the menu opens from.
 * - `menuRef`: the menu element itself, measured for its natural size and watched for changes.
 * - `prefer`: the side and alignment the menu prefers; `fitMenu` may answer otherwise.
 */
export function useMenuFit(
  open: boolean,
  wrapperRef: RefObject<HTMLElement | null>,
  anchorRef: RefObject<HTMLElement | null>,
  menuRef: RefObject<HTMLElement | null>,
  prefer: { side: 'above' | 'below'; align: 'start' | 'end' },
): CSSProperties {
  const [placement, setPlacement] = useState<Placement | null>(null)
  const { side: preferSide, align: preferAlign } = prefer

  const measure = useCallback((): void => {
    const wrapper = wrapperRef.current
    const anchor = anchorRef.current
    const menu = menuRef.current
    if (wrapper === null || anchor === null || menu === null) return
    // The natural size, with the constraints off: the menu as its content wants it, which is
    // the size the room is measured against. The vertical border is `offsetHeight -
    // clientHeight`; `scrollHeight` is the content's full height, which the cap must cover.
    const previousMaxWidth = menu.style.maxWidth
    const previousMaxHeight = menu.style.maxHeight
    menu.style.maxWidth = 'none'
    menu.style.maxHeight = 'none'
    const width = menu.offsetWidth
    const height = menu.scrollHeight + (menu.offsetHeight - menu.clientHeight)
    menu.style.maxWidth = previousMaxWidth
    menu.style.maxHeight = previousMaxHeight
    const wrapperRect = wrapper.getBoundingClientRect()
    const anchorRect = anchor.getBoundingClientRect()
    const fit = fitMenu({
      anchor: {
        left: anchorRect.left,
        top: anchorRect.top,
        right: anchorRect.right,
        bottom: anchorRect.bottom,
      },
      menu: { width, height },
      bounds: menuBounds(menu),
      side: preferSide,
      align: preferAlign,
    })
    const next: Placement = {
      left: fit.left - wrapperRect.left,
      top: fit.top - wrapperRect.top,
      maxWidth: fit.maxWidth,
      maxHeight: fit.maxHeight,
    }
    // The same placement is not a new placement: a `ResizeObserver` that wakes on the menu's
    // own size change must not schedule a render forever.
    setPlacement((previous) => {
      if (
        previous !== null &&
        previous.left === next.left &&
        previous.top === next.top &&
        previous.maxWidth === next.maxWidth &&
        previous.maxHeight === next.maxHeight
      ) {
        return previous
      }
      return next
    })
  }, [wrapperRef, anchorRef, menuRef, preferSide, preferAlign])

  // The placement happens in a layout effect, so the placed style is in the DOM before the
  // paint and before any passive effect (a focus effect inside the menu included) runs. A
  // reopen measures again for the same reason: a placement from an earlier open is never
  // painted, because this effect replaces it before the paint.
  useLayoutEffect(() => {
    if (!open) return
    measure()
  }, [open, measure])

  // The room moves: a resize, a change of fullscreen, and the menu's own size changing while
  // it is open (the option list can change under an open menu). Every listener and the
  // observer come down on close and unmount.
  useEffect(() => {
    if (!open) return
    const remeasure = (): void => {
      measure()
    }
    window.addEventListener('resize', remeasure)
    document.addEventListener('fullscreenchange', remeasure)
    let observer: ResizeObserver | null = null
    const menu = menuRef.current
    if (menu !== null && typeof ResizeObserver !== 'undefined') {
      observer = new ResizeObserver(remeasure)
      observer.observe(menu)
    }
    return () => {
      window.removeEventListener('resize', remeasure)
      document.removeEventListener('fullscreenchange', remeasure)
      observer?.disconnect()
    }
  }, [open, measure, menuRef])

  if (!open || placement === null) return HIDDEN
  return {
    left: placement.left,
    top: placement.top,
    maxWidth: placement.maxWidth,
    maxHeight: placement.maxHeight,
  }
}