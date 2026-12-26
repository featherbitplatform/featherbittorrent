// @vitest-environment jsdom
/**
 * The folder picker with nested roots. The fake server returns the real fs shapes: roots is an array
 * of paths and list() returns bare folder names beside the requested path.
 *
 * @module components/FolderPicker.test
 */
import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react'
import { useState } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import FolderPicker from './FolderPicker'
import { createClient } from '../api/client'

afterEach(cleanup)

const BASE = 'http://localhost'

function json(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } })
}

function server(
  roots: string[],
  dirs: Record<string, string[]>,
  beforeList?: (path: string) => Promise<void> | void,
) {
  const listed: string[] = []
  const fetchFn = async (input: RequestInfo | URL, _init?: RequestInit): Promise<Response> => {
    const url = String(input)
    if (url === '/api/v1/fs/roots') return json(200, roots)
    if (url.startsWith('/api/v1/fs/list')) {
      const path = new URL(url, BASE).searchParams.get('path') ?? ''
      if (beforeList !== undefined) await beforeList(path)
      listed.push(path)
      return json(200, { path, dirs: dirs[path] ?? [] })
    }
    return json(404, { error: { code: 'not_found', message: 'nothing at that path' } })
  }
  return {
    client: createClient(fetchFn, () => 'csrf-value', () => 0, () => {}),
    listed,
  }
}

async function flush(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0))
    await new Promise((resolve) => setTimeout(resolve, 0))
  })
}

function row(container: HTMLElement, path: string): Element | null {
  return container.querySelector(`[data-folder="${path}"]`)
}

function note(container: HTMLElement, path: string): string {
  return row(container, path)?.textContent ?? ''
}

describe('opening a value with nested roots', () => {
  it('opens only the chain from the deepest root containing the value', async () => {
    const { client, listed } = server(
      ['/home/ann/dl', '/home/ann', '/'],
      { '/home/ann/dl': [], '/home/ann': [], '/': [], '/home': [] },
    )
    const onPathChange = vi.fn()
    const { container } = render(
      <FolderPicker client={client} value="/home/ann/dl" keep onPathChange={onPathChange} />,
    )
    await flush()

    expect(listed).toEqual(['/home/ann/dl'])
    expect(onPathChange).not.toHaveBeenCalled()
    expect(row(container, '/home/ann/dl')?.getAttribute('aria-pressed')).toBe('true')
  })

  it('opens every folder from a filesystem root to the value', async () => {
    const { client, listed } = server(
      ['/'],
      { '/': ['mnt'], '/mnt': ['usb'], '/mnt/usb': ['x'], '/mnt/usb/x': [] },
    )
    const { container } = render(
      <FolderPicker client={client} value="/mnt/usb/x" keep onPathChange={vi.fn()} />,
    )
    await flush()
    await flush()

    expect([...listed].sort()).toEqual(['/', '/mnt', '/mnt/usb', '/mnt/usb/x'].sort())
    expect(row(container, '/mnt/usb/x')).not.toBeNull()
  })

  it('opens nothing and keeps a value outside every root', async () => {
    const { client, listed } = server(['/home/ann/dl', '/home/ann'], {})
    const onPathChange = vi.fn()
    const { container } = render(
      <FolderPicker client={client} value="/outside" keep onPathChange={onPathChange} />,
    )
    await flush()

    expect(listed).toEqual([])
    expect(onPathChange).not.toHaveBeenCalled()
    expect(container.querySelector('[aria-pressed="true"]')).toBeNull()
  })
})

describe('the first saved row scroll', () => {
  it('scrolls once when the row appears and not after later clicks', async () => {
    const { client } = server(['/'], {
      '/': ['data'],
      '/data': ['saved'],
      '/data/saved': [],
    })
    const scrollIntoView = vi.fn()
    const original = HTMLElement.prototype.scrollIntoView
    HTMLElement.prototype.scrollIntoView = scrollIntoView

    function Harness() {
      const [value, setValue] = useState('/data/saved')
      return <FolderPicker client={client} value={value} keep onPathChange={setValue} />
    }

    try {
      const { container } = render(<Harness />)
      await waitFor(() => expect(row(container, '/data/saved')).not.toBeNull())
      await flush()
      expect(scrollIntoView).toHaveBeenCalledTimes(1)
      expect(scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' })

      const dataRow = row(container, '/data') as Element
      fireEvent.click(dataRow)
      await flush()
      fireEvent.click(dataRow)
      await flush()
      fireEvent.click(dataRow)
      await flush()
      fireEvent.click(row(container, '/') as Element)
      await flush()
      fireEvent.click(dataRow)
      await waitFor(() => expect(row(container, '/data/saved')).not.toBeNull())
      await flush()
      expect(scrollIntoView).toHaveBeenCalledTimes(1)
    } finally {
      HTMLElement.prototype.scrollIntoView = original
    }
  })
})

describe('a pick before the first scroll', () => {
  it('disarms the initial scroll so a slow folder never moves the list', async () => {
    let release = () => {}
    const slow = new Promise<void>((resolve) => {
      release = resolve
    })
    const { client } = server(
      ['/'],
      { '/': ['slow'], '/slow': ['place'], '/slow/place': [] },
      async (path) => {
        if (path === '/slow') await slow
      },
    )
    const scrollIntoView = vi.fn()
    const original = HTMLElement.prototype.scrollIntoView
    HTMLElement.prototype.scrollIntoView = scrollIntoView

    try {
      const { container } = render(
        <FolderPicker client={client} value="/slow/place" keep onPathChange={vi.fn()} />,
      )
      await waitFor(() => expect(row(container, '/slow')).not.toBeNull())
      fireEvent.click(row(container, '/') as Element)
      release()
      await waitFor(() => expect(row(container, '/slow/place')).not.toBeNull())
      await flush()
      expect(scrollIntoView).not.toHaveBeenCalled()
    } finally {
      HTMLElement.prototype.scrollIntoView = original
    }
  })
})

describe('the default note', () => {
  it('marks the root equal to start, not the first root', async () => {
    const { client } = server(['/home/ann/dl', '/home/ann', '/'], {})
    const { container } = render(
      <FolderPicker
        client={client}
        value="/home/ann"
        start="/home/ann"
        onPathChange={vi.fn()}
      />,
    )
    await flush()

    expect(note(container, '/home/ann')).toContain('default')
    expect(note(container, '/home/ann/dl')).not.toContain('default')
  })

  it('marks no root when start is below every root', async () => {
    const { client } = server(
      ['/home/ann/dl', '/home/ann', '/'],
      { '/home/ann/dl': ['sub'], '/home/ann/dl/sub': [] },
    )
    const { container } = render(
      <FolderPicker
        client={client}
        value="/home/ann/dl/sub"
        start="/home/ann/dl/sub"
        onPathChange={vi.fn()}
      />,
    )
    await flush()
    await flush()

    const rows = Array.from(container.querySelectorAll('[data-folder]'))
    expect(rows.length).toBeGreaterThan(0)
    expect(rows.every((item) => !item.textContent?.includes('default'))).toBe(true)
  })

  it('stays on the first root when start is absent', async () => {
    const { client } = server(['/home/ann/dl', '/home/ann', '/'], {})
    const { container } = render(
      <FolderPicker client={client} value="" keep onPathChange={vi.fn()} />,
    )
    await flush()

    expect(note(container, '/home/ann/dl')).toContain('default')
    expect(note(container, '/home/ann')).not.toContain('default')
  })
})
