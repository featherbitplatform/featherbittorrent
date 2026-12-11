/**
 * The hook that places a pop-up menu: the reading of the real boxes behind `menuFit.ts`.
 *
 * A menu is `position: absolute` inside a `relative` wrapper, so the hook places it relative to
 * that wrapper, never with `position: fixed` (an ancestor with a transform would move a fixed
 * box). While the menu is closed, or before its first measurement, it is in the tree for one
 * layout pass, invisible, and then placed: no flash at a wrong place. The measurement runs in a
 * layout effect, and the placement it computes is written to the element itself as well as kept
 * in state: opening is a discrete update, and React flushes the passive effects of the open
 * commit before it renders the state the layout effect scheduled, so a focus effect inside the
 * menu would otherwise run against a hidden menu, and a browser refuses to focus a hidden
 * element. The element is placed and visible when the layout effect returns.
 *
 * The measurement is two passes. The natural width is the content's own max-content width,
 * measured at left 0 and top 0 (an absolute box shrinks to fit the room its containing block
 * leaves, so the current placement would change what is measured) and rounded up to whole
 * pixels (an integer `offsetWidth` would round down: 175.6 px would become 175, narrower than
 * the text), clamped between the minimum and the maximum the caller names, and capped to the
 * room's. The height is then measured at that final width: a menu wider than the room wraps,
 * and a wrapped menu is taller than the unwrapped one.
 *
 * The room is measured live: a window resize, a change of fullscreen, and the option list
 * itself changing while the menu is open (a `ResizeObserver` and a `MutationObserver` on the
 * menu) all re-measure it, and every listener and both observers come down on close and
 * unmount. The placement dies with the open, so a reopen is hidden until it is measured again
 * and never starts from the previous placement.
 *
 * @module useMenuFit
 */
import { useCallback, useEffect, useLayoutEffect, useState } from 'react'
import type { CSSProperties, RefObject } from 'react'
import { fitMenu, MENU_MARGIN } from './menuFit'
import type { Box } from './menuFit'

/** A measured placement: where the menu goes relative to its wrapper, and how big it is. */
interface Placement {
  left: number
  top: number
  width: number
  minWidth: number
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
 * - `prefer`: the side and alignment the menu prefers (`fitMenu` may answer otherwise), and
 *   the width bounds the menu's own content may ask for: `minWidth` keeps the menu at least
 *   this wide even when the room is narrower (the style never asks for more than the room
 *   has), `maxWidth` caps how wide a long option may make it. Both absent: the measured
 *   content width is the natural width.
 */
export function useMenuFit(
  open: boolean,
  wrapperRef: RefObject<HTMLElement | null>,
  anchorRef: RefObject<HTMLElement | null>,
  menuRef: RefObject<HTMLElement | null>,
  prefer: {
    side: 'above' | 'below'
    align: 'start' | 'end'
    minWidth?: number
    maxWidth?: number
  },
): CSSProperties {
  const [placement, setPlacement] = useState<Placement | null>(null)
  const {
    side: preferSide,
    align: preferAlign,
    minWidth: preferMinWidth,
    maxWidth: preferMaxWidth,
  } = prefer

  const measure = useCallback((): void => {
    const wrapper = wrapperRef.current
    const anchor = anchorRef.current
    const menu = menuRef.current
    if (wrapper === null || anchor === null || menu === null) return
    const bounds = menuBounds(menu)
    const anchorRect = anchor.getBoundingClientRect()
    const wrapperRect = wrapper.getBoundingClientRect()

    // The measurement, with the constraints and the placement off: an absolute box shrinks to
    // fit the room its containing block leaves, so the current left/top would change what is
    // measured, and a stale placement from an earlier open would too. The box is measured at
    // left 0 and top 0, sized to its content (`max-content`), unconstrained. Every property
    // the measurement sets goes back the way it was.
    const previous = {
      left: menu.style.left,
      top: menu.style.top,
      width: menu.style.width,
      minWidth: menu.style.minWidth,
      maxWidth: menu.style.maxWidth,
      maxHeight: menu.style.maxHeight,
    }
    menu.style.left = '0'
    menu.style.top = '0'
    menu.style.width = 'max-content'
    menu.style.minWidth = ''
    menu.style.maxWidth = 'none'
    menu.style.maxHeight = 'none'
    // Pass 1: the content's own width, the max-content width. `offsetWidth` is an integer and
    // would round a fractional width down: 175.6 px would become 175, narrower than the text,
    // and the last word would wrap in a menu that never wrapped before. The rect's width is
    // the fraction, and the whole-pixel width is its ceiling. The width the menu will have is
    // that, clamped between the minimum and the maximum the caller names, and capped to the
    // room's (the bounds' width minus the margin on both sides).
    const measuredWidth = Math.ceil(menu.getBoundingClientRect().width)
    const naturalWidth = Math.min(
      Math.max(measuredWidth, preferMinWidth ?? 0),
      preferMaxWidth ?? Number.POSITIVE_INFINITY,
    )
    const roomWidth = Math.max(0, bounds.right - bounds.left - 2 * MENU_MARGIN)
    const width = Math.min(naturalWidth, roomWidth)
    // Pass 2: the height at the width the menu will have. A menu wider than the room wraps,
    // and a wrapped menu is taller than the unwrapped one: measuring the height at
    // max-content would place an above menu by a height it will not have, and it would hang
    // down over its button. The vertical border is `offsetHeight - clientHeight`;
    // `scrollHeight` is the content's full height, which the cap must cover.
    menu.style.width = `${width}px`
    const height = menu.scrollHeight + (menu.offsetHeight - menu.clientHeight)
    menu.style.left = previous.left
    menu.style.top = previous.top
    menu.style.width = previous.width
    menu.style.minWidth = previous.minWidth
    menu.style.maxWidth = previous.maxWidth
    menu.style.maxHeight = previous.maxHeight

    const fit = fitMenu({
      anchor: {
        left: anchorRect.left,
        top: anchorRect.top,
        right: anchorRect.right,
        bottom: anchorRect.bottom,
      },
      menu: { width, height },
      bounds,
      side: preferSide,
      align: preferAlign,
    })
    // The style's own minimum and maximum. A CSS minimum beats max-width, so the caller's
    // minimum is never more than the room has: in a narrow room the menu takes the room's
    // width instead of being cut off by its own minimum. The caller's maximum, and the
    // room's, whichever is smaller.
    const minWidth = Math.min(preferMinWidth ?? 0, fit.maxWidth)
    const maxWidth = Math.min(preferMaxWidth ?? Number.POSITIVE_INFINITY, fit.maxWidth)
    const next: Placement = {
      left: fit.left - wrapperRect.left,
      top: fit.top - wrapperRect.top,
      width,
      minWidth,
      maxWidth,
      maxHeight: fit.maxHeight,
    }
    // Write the placement to the element itself, before anything else can look at it: opening
    // is a discrete update, and React flushes the passive effects of the open commit before it
    // renders the state scheduled below. A focus effect inside the menu (the player's menus,
    // the torrent's More) runs in that window, and a browser refuses to focus a hidden
    // element, so the element must be placed and visible when this function returns.
    menu.style.visibility = ''
    menu.style.left = `${next.left}px`
    menu.style.top = `${next.top}px`
    menu.style.width = `${next.width}px`
    menu.style.minWidth = `${next.minWidth}px`
    menu.style.maxWidth = `${next.maxWidth}px`
    menu.style.maxHeight = `${next.maxHeight}px`
    // The same placement is not a new placement: a `ResizeObserver` that wakes on the menu's
    // own size change must not schedule a render forever.
    setPlacement((previousPlacement) => {
      if (
        previousPlacement !== null &&
        previousPlacement.left === next.left &&
        previousPlacement.top === next.top &&
        previousPlacement.width === next.width &&
        previousPlacement.minWidth === next.minWidth &&
        previousPlacement.maxWidth === next.maxWidth &&
        previousPlacement.maxHeight === next.maxHeight
      ) {
        return previousPlacement
      }
      return next
    })
  }, [wrapperRef, anchorRef, menuRef, preferSide, preferAlign, preferMinWidth, preferMaxWidth])

  // The placement happens in a layout effect, so the placed style is in the DOM before the
  // paint and before any passive effect (a focus effect inside the menu included) runs. The
  // cleanup sets the state back (a cleanup may set state, which the effect body may not): the
  // placement dies with the open, so a reopen is hidden until it is measured again and never
  // starts from the previous placement.
  useLayoutEffect(() => {
    if (!open) return
    measure()
    return () => {
      setPlacement(null)
    }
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
    // The option list changes under an open menu (a longer name, a track added): with the
    // width fixed in px the menu's own size no longer moves when the row count stays the
    // same, so the ResizeObserver stays quiet and the content's change is what wakes the hook.
    // Attributes are not watched: the hook's own style writes are attributes, and they must
    // not trigger it.
    let contentObserver: MutationObserver | null = null
    if (menu !== null && typeof MutationObserver !== 'undefined') {
      contentObserver = new MutationObserver(remeasure)
      contentObserver.observe(menu, { childList: true, subtree: true, characterData: true })
    }
    return () => {
      window.removeEventListener('resize', remeasure)
      document.removeEventListener('fullscreenchange', remeasure)
      observer?.disconnect()
      contentObserver?.disconnect()
    }
  }, [open, measure, menuRef])

  if (!open || placement === null) return HIDDEN
  return {
    left: placement.left,
    top: placement.top,
    width: placement.width,
    minWidth: placement.minWidth,
    maxWidth: placement.maxWidth,
    maxHeight: placement.maxHeight,
  }
}