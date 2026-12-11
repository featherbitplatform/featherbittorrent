/**
 * The menu geometry, the rules a TV showed the need for: a menu fits the room beside its
 * button, moves to stay inside the box that holds it, flips to the side with more room, and is
 * capped to scroll when it is taller than the room. Pure numbers, no DOM: the hook that reads
 * the real boxes is `useMenuFit.ts`. The gap (4) and the margin (8) are spelled as the literal
 * values the rule names, so a mutation of the constants themselves cannot move an expectation.
 *
 * @module menuFit.test
 */
import { describe, expect, it } from 'vitest'
import { fitMenu } from './menuFit'
import type { Box, MenuFitInput } from './menuFit'

/** The input a case builds its fit from; the defaults are the brief's preferred side and start. */
function input(
  over: Pick<MenuFitInput, 'anchor' | 'menu' | 'bounds'> &
    Partial<Pick<MenuFitInput, 'side' | 'align'>>,
): MenuFitInput {
  return { side: 'above', align: 'start', ...over }
}

describe('fitMenu', () => {
  it('a_menu_that_fits_opens_on_the_preferred_side_at_the_button', () => {
    const anchor: Box = { left: 100, top: 500, right: 200, bottom: 540 }
    const bounds: Box = { left: 0, top: 0, right: 1000, bottom: 800 }
    // roomAbove = 500 - 4 - (0 + 8) = 488, so the 200-tall menu fits above: it opens there,
    // at the button, the gap between.
    const fit = fitMenu(input({ anchor, menu: { width: 180, height: 200 }, bounds }))
    expect(fit.side, 'a menu that fits did not stay on its preferred side').toBe('above')
    expect(fit.left, 'a menu that fits did not open at its button').toBe(anchor.left)
    expect(fit.top, 'a menu that fits did not open the gap above its button').toBe(500 - 4 - 200)
  })

  it('a_menu_past_the_right_edge_is_moved_left_to_fit', () => {
    const anchor: Box = { left: 900, top: 300, right: 980, bottom: 340 }
    const bounds: Box = { left: 0, top: 0, right: 1000, bottom: 800 }
    // The menu at the button would reach 900 + 300 = 1200, past the bounds' right edge; the
    // clamp keeps the margin: 1000 - 8 - 300 = 692.
    const fit = fitMenu(
      input({ anchor, menu: { width: 300, height: 100 }, bounds, side: 'below' }),
    )
    expect(fit.left, 'the menu leaves the bounds on the right').toBe(692)
  })

  it('a_menu_past_the_left_edge_is_moved_right_to_fit', () => {
    const anchor: Box = { left: 20, top: 300, right: 100, bottom: 340 }
    const bounds: Box = { left: 0, top: 0, right: 1000, bottom: 800 }
    // End-aligned at the button the menu would start at 100 - 300 = -200, left of everything;
    // the clamp keeps the margin: 0 + 8 = 8.
    const fit = fitMenu(
      input({ anchor, menu: { width: 300, height: 100 }, bounds, side: 'below', align: 'end' }),
    )
    expect(fit.left, 'the menu leaves the bounds on the left').toBe(8)
  })

  it('a_menu_taller_than_the_room_is_capped_and_scrolls', () => {
    // roomAbove = 162 - 4 - (0 + 8) = 150 and roomBelow = 254 - 8 - (202 + 4) = 40: the
    // 400-tall menu fits neither room, and the side with more room keeps the menu, capped.
    const anchor: Box = { left: 100, top: 162, right: 200, bottom: 202 }
    const bounds: Box = { left: 0, top: 0, right: 1000, bottom: 254 }
    const fit = fitMenu(input({ anchor, menu: { width: 180, height: 400 }, bounds }))
    expect(fit.side, 'a menu taller than both rooms left the side with more room').toBe('above')
    expect(fit.maxHeight, 'the menu is taller than the room above').toBe(150)
    expect(fit.top, 'the capped menu does not end the gap above the button').toBe(162 - 4 - 150)
  })

  it('a_menu_flips_to_the_side_with_more_room', () => {
    // roomBelow = 424 - 8 - (352 + 4) = 60 and roomAbove = 312 - 4 - (0 + 8) = 300: the
    // 200-tall menu does not fit below, and above has the more room, so the menu flips.
    const anchor: Box = { left: 100, top: 312, right: 200, bottom: 352 }
    const bounds: Box = { left: 0, top: 0, right: 1000, bottom: 424 }
    const fit = fitMenu(
      input({ anchor, menu: { width: 180, height: 200 }, bounds, side: 'below' }),
    )
    expect(fit.side, 'the menu did not flip to the side with more room').toBe('above')
    expect(fit.maxHeight, 'the flipped menu kept the room of the side it left').toBe(300)
  })

  it('a_menu_wider_than_the_bounds_gets_the_bounds_width', () => {
    const anchor: Box = { left: 300, top: 100, right: 400, bottom: 140 }
    const bounds: Box = { left: 100, top: 0, right: 600, bottom: 800 }
    // The bounds are 500 wide: the menu takes 500 - 2 * 8 = 484, and the clamp range collapses
    // to the bounds' left margin (100 + 8 = 108), which is where the menu goes.
    const fit = fitMenu(
      input({ anchor, menu: { width: 900, height: 100 }, bounds, side: 'below' }),
    )
    expect(fit.maxWidth, 'a wider-than-bounds menu did not take the bounds width').toBe(484)
    expect(fit.left, 'a wider-than-bounds menu did not keep the bounds margin').toBe(100 + 8)
  })
})