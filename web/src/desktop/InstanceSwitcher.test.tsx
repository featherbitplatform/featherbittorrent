// @vitest-environment jsdom
/**
 * The switcher lists This computer first whatever order the list came in, marks the connected
 * instance, and says what was picked.
 *
 * @module desktop/InstanceSwitcher.test
 */
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'

vi.mock('./bridge', () => ({ LOCAL_ID: 'local' }))

import { InstanceSwitcher } from './InstanceSwitcher'

/** The viewport the tests run in: jsdom reports 0 for the document element's client size, and
 *  the menu needs the room a real window gives it. The originals are captured here and put
 *  back after every test. */
const documentElementOriginals = ['clientWidth', 'clientHeight'].map(
  (name) =>
    [name, Object.getOwnPropertyDescriptor(document.documentElement, name)] as const,
)

afterEach(() => {
  cleanup()
  for (const [name, original] of documentElementOriginals) {
    if (original === undefined) {
      delete (document.documentElement as unknown as Record<string, unknown>)[name]
    } else {
      Object.defineProperty(document.documentElement, name, original)
    }
  }
})

/** Stand in for the browser's viewport, so the menu has the room a real window gives it. */
function stubViewport(): void {
  Object.defineProperty(document.documentElement, 'clientWidth', {
    configurable: true,
    get: () => 1024,
  })
  Object.defineProperty(document.documentElement, 'clientHeight', {
    configurable: true,
    get: () => 768,
  })
}

const ITEMS = [
  { id: 'nas', name: 'NAS', url: 'https://nas.example', saved_password: true },
  { id: 'local', name: 'This computer', url: '', saved_password: false },
  { id: 'pi', name: 'Pi at home', url: 'http://pi.local:8090', saved_password: false },
]

it('switcher_lists_this_computer_first', () => {
  const onSwitch = vi.fn()
  const onManage = vi.fn()
  render(<InstanceSwitcher instances={ITEMS} current="pi" onSwitch={onSwitch} onManage={onManage} />)
  expect(screen.queryByRole('menu')).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: 'Instance: Pi at home' }))
  const rows = screen.getAllByRole('menuitemradio')
  expect(rows.map((row) => row.textContent)).toEqual([
    'This computer',
    'NAShttps://nas.example',
    'Pi at homehttp://pi.local:8090',
  ])
  expect(rows.map((row) => row.getAttribute('aria-checked'))).toEqual(['false', 'false', 'true'])

  fireEvent.click(rows[1]!)
  expect(onSwitch).toHaveBeenCalledWith('nas')
  expect(screen.queryByRole('menu'), 'the menu stayed open after a pick').toBeNull()

  fireEvent.click(screen.getByRole('button', { name: 'Instance: Pi at home' }))
  fireEvent.click(screen.getByRole('menuitem', { name: 'Manage instances' }))
  expect(onManage).toHaveBeenCalledTimes(1)
})

it('escape_closes_the_menu', () => {
  render(<InstanceSwitcher instances={ITEMS} current="local" onSwitch={vi.fn()} onManage={vi.fn()} />)
  fireEvent.click(screen.getByRole('button', { name: 'Instance: This computer' }))
  expect(screen.getByRole('menu')).toBeTruthy()
  fireEvent.keyDown(document, { key: 'Escape' })
  expect(screen.queryByRole('menu')).toBeNull()
})

it('the_open_menu_does_not_drag_the_window', () => {
  render(<InstanceSwitcher instances={ITEMS} current="local" onSwitch={vi.fn()} onManage={vi.fn()} />)
  fireEvent.click(screen.getByRole('button', { name: 'Instance: This computer' }))
  expect(screen.getByRole('menu').getAttribute('data-tauri-drag-region')).toBe('false')
})

it('the_instance_menu_is_288_px_wide_when_there_is_room', () => {
  // The menu is the 288 px of the old `w-72` class, now the hook's: a fixed width both the
  // minimum and the maximum of, so it is 288 px wide whenever there is room, and a narrower
  // room shrinks it (the rows truncate inside whatever width it gets). jsdom reports 0 for the
  // viewport, so the test stands in for the browser's 1024 by 768.
  stubViewport()
  render(<InstanceSwitcher instances={ITEMS} current="local" onSwitch={vi.fn()} onManage={vi.fn()} />)
  fireEvent.click(screen.getByRole('button', { name: 'Instance: This computer' }))
  const menu = screen.getByRole('menu')
  expect(menu.style.width, 'the instance menu lost its width').toBe('288px')
})
