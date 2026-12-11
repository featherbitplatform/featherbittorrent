/**
 * The geometry of a pop-up menu: where it opens when the room around its button is measured.
 *
 * The three menus of the page (the player's Audio and Subtitles, a torrent's More, the desktop
 * app's instance list) are placed by this file and by `useMenuFit.ts`, which reads the real
 * boxes: pure numbers here, the DOM there. The rules are the ones a TV showed the need for: a
 * menu is never wider than the room inside the box that holds it, never taller than the room on
 * the side it opens on, it moves to stay inside that box, and a menu taller than both rooms
 * opens on the side with more room, capped to scroll.
 *
 * @module menuFit
 */

/** A box in viewport coordinates. */
export interface Box {
  left: number
  top: number
  right: number
  bottom: number
}

/** What `fitMenu` is given: the button, the menu's natural size, the box, the preferences. */
export interface MenuFitInput {
  /** The button the menu opens from, in viewport coordinates. */
  anchor: Box
  /** The menu's natural size, unconstrained. */
  menu: { width: number; height: number }
  /** The box the menu must stay inside, in viewport coordinates. */
  bounds: Box
  /** The preferred side: `above` opens over the button, `below` under it. */
  side: 'above' | 'below'
  /** `start` aligns the menu's left edge with the button's; `end` aligns the right edges. */
  align: 'start' | 'end'
}

/** Where the menu goes and how big it may get: the answer `fitMenu` gives. */
export interface MenuFit {
  /** The side the menu opens on, which is not always the preferred one. */
  side: 'above' | 'below'
  /** The viewport x of the menu's left edge. */
  left: number
  /** The viewport y of the menu's top edge. */
  top: number
  /** The most width the room allows, so the menu wraps and scrolls inside it. */
  maxWidth: number
  /** The most height the room allows, so a taller menu scrolls instead of being cut off. */
  maxHeight: number
}

/** The px between the button and the menu. */
export const MENU_GAP = 4
/** The px kept free between the menu and the bounds. */
export const MENU_MARGIN = 8

/**
 * Where a menu of a given natural size opens, given the button it opens from, the box it must
 * stay inside, and the side and alignment the caller prefers.
 *
 * The width is capped to the box's own room (the box's width minus the margin on both sides);
 * the side is the preferred one when the menu fits in its room, and otherwise the side with
 * more room (a tie keeps the preferred side); the height is capped to the room of the chosen
 * side, so the menu scrolls instead of being cut off; and the left edge, aligned with the
 * button's left or right edge, is clamped into the box so the margin on both sides stays free.
 * When that clamp range is empty - the menu is wider than the box leaves room to move - the
 * lower end wins, so the menu keeps the margin on the box's left.
 */
export function fitMenu(input: MenuFitInput): MenuFit {
  const { anchor, menu, bounds, side, align } = input
  const maxWidth = Math.max(0, bounds.right - bounds.left - 2 * MENU_MARGIN)
  const width = Math.min(menu.width, maxWidth)
  const roomAbove = anchor.top - MENU_GAP - (bounds.top + MENU_MARGIN)
  const roomBelow = bounds.bottom - MENU_MARGIN - (anchor.bottom + MENU_GAP)
  // The preferred side when the menu fits in its room; otherwise the side with more room, and
  // a tie keeps the preferred side.
  let chosen: 'above' | 'below'
  if (side === 'above') {
    chosen = menu.height <= roomAbove || roomBelow <= roomAbove ? 'above' : 'below'
  } else {
    chosen = menu.height <= roomBelow || roomAbove <= roomBelow ? 'below' : 'above'
  }
  const room = chosen === 'above' ? roomAbove : roomBelow
  const maxHeight = Math.max(0, room)
  const height = Math.min(menu.height, maxHeight)
  const top = chosen === 'above' ? anchor.top - MENU_GAP - height : anchor.bottom + MENU_GAP
  const rawLeft = align === 'start' ? anchor.left : anchor.right - width
  const lower = bounds.left + MENU_MARGIN
  const upper = bounds.right - MENU_MARGIN - width
  const left = upper >= lower ? Math.min(Math.max(rawLeft, lower), upper) : lower
  return { side: chosen, left, top, maxWidth, maxHeight }
}