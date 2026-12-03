// @vitest-environment jsdom
/**
 * How the hook that reports unsaved changes keeps pace with the page.
 *
 * A `MutationObserver` callback runs right after React has put a new render in the page and before
 * any passive effect, so reading the registry inside one shows whether the hook is late: the page
 * must never show a state the registry does not yet report.
 *
 * @module components/settings/useSectionDirty.test
 */
import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import { useState } from 'react'
import type { ReactNode } from 'react'
import { SectionDirtyContext, useSectionDirty } from './useSectionDirty'
import type { DirtyEntry } from './useSectionDirty'

afterEach(cleanup)

function Probe({ expose }: { expose(set: (dirty: boolean) => void): void }) {
  const [dirty, setDirty] = useState(true)
  expose(setDirty)
  useSectionDirty(dirty, () => Promise.resolve(true))
  return <span data-testid="state">{dirty ? 'dirty' : 'clean'}</span>
}

describe('the hook', () => {
  it('the_registry_reports_the_new_state_as_soon_as_the_page_shows_it', async () => {
    let entry: (() => DirtyEntry) | null = null
    const registry = { register: (next: (() => DirtyEntry) | null) => void (entry = next) }
    const Wrap = ({ children }: { children: ReactNode }) => (
      <SectionDirtyContext.Provider value={registry}>{children}</SectionDirtyContext.Provider>
    )

    let setDirty: ((dirty: boolean) => void) | null = null
    render(<Probe expose={(setter) => void (setDirty = setter)} />, { wrapper: Wrap })
    expect(setDirty).not.toBeNull()
    expect(entry!().dirty).toBe(true)
    expect(screen.getByTestId('state').textContent).toBe('dirty')

    // The observer fires as soon as the page shows the new state, before any passive effect.
    const seen: boolean[] = []
    let notify: () => void = () => {}
    const observed = new Promise<void>((resolve) => void (notify = resolve))
    const observer = new MutationObserver(() => {
      seen.push(entry!().dirty)
      notify()
    })
    observer.observe(document.body, { subtree: true, childList: true, characterData: true })

    // The update comes from a plain task, outside React's act, so React treats it as an ordinary
    // update and does not flush its passive effects early. React Testing Library sets the act flag;
    // no type definition here declares it, so it is read through a cast.
    const actEnvironment = globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }
    const acting = actEnvironment.IS_REACT_ACT_ENVIRONMENT
    actEnvironment.IS_REACT_ACT_ENVIRONMENT = false
    try {
      setTimeout(() => setDirty!(false), 0)
      await observed
    } finally {
      actEnvironment.IS_REACT_ACT_ENVIRONMENT = acting
    }
    observer.disconnect()

    expect(screen.getByTestId('state').textContent).toBe('clean')
    expect(seen[0]).toBe(false)
  })
})
