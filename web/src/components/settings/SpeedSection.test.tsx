// @vitest-environment jsdom
/**
 * The Speed section of Settings: the five numbers the terminal's settings screen has, saved through
 * `PUT /api/v1/settings/speed`, and on a server that has no settings routes the same form saved through
 * the engine routes with a line saying why.
 *
 * @module components/settings/SpeedSection.test
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import SpeedSection, { TOO_OLD } from './SpeedSection'
import { SectionDirtyContext } from './useSectionDirty'
import type { DirtyEntry } from './useSectionDirty'
import { ApiError, createClient } from '../../api/client'
import type { Api, SessionInfo } from '../../api/client'

afterEach(cleanup)

const SPEED = { download_kib: 1024, upload_kib: null, active_downloads: 3, active_seeds: 5, active_total: 500 }
const DOWNLOADS = {
  default_dir: '/data',
  unfinished_dir: null,
  start_paused: false,
  watch_dir: null,
  on_complete: { program: null, editable: false },
  watch_problem: null,
  on_complete_problem: null,
}

const field = (name: string) => screen.getByLabelText(name) as HTMLInputElement
const type = (name: string, value: string) => fireEvent.change(field(name), { target: { value } })
const save = () => fireEvent.click(screen.getByRole('button', { name: 'Save' }))

interface Call {
  method: string
  url: string
  body: unknown
}

/** The real client over a fake fetch that answers the settings routes the way A3 does. */
function serverClient(speed = SPEED) {
  const calls: Call[] = []
  const fetchFn = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const call = { method: init?.method ?? 'GET', url: String(input), body: init?.body ? JSON.parse(String(init.body)) : undefined }
    calls.push(call)
    const answered = call.method === 'PUT' ? (call.body as typeof SPEED) : speed
    return new Response(JSON.stringify({ speed: answered, downloads: DOWNLOADS }), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    })
  }) as typeof fetch
  return { calls, client: createClient(fetchFn, () => 'tok', () => 0, () => {}) }
}

describe('on a server with the settings routes', () => {
  it('shows the server values', async () => {
    const { client } = serverClient()
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('3')
    expect(field('Download limit KiB/s').value).toBe('1024')
    expect(field('Upload limit KiB/s').value).toBe('0')
    expect(field('Active seeds').value).toBe('5')
    expect(field('Active total').value).toBe('500')
    expect(screen.getByRole('heading', { name: 'Queue' })).toBeTruthy()
    expect(screen.queryByText(TOO_OLD)).toBeNull()
  })

  it('save_puts_speed_route', async () => {
    const { client, calls } = serverClient()
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('3')
    type('Download limit KiB/s', '64')
    type('Active seeds', '')
    save()
    await screen.findByText('Saved.')
    const put = calls.find((c) => c.method === 'PUT')!
    expect(put.url).toBe('/api/v1/settings/speed')
    expect(put.body).toEqual({ download_kib: 64, upload_kib: null, active_downloads: 3, active_seeds: null, active_total: 500 })
  })

  it('a bad value is refused in the form and nothing is sent', async () => {
    const { client, calls } = serverClient()
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('3')
    for (const bad of ['-1', 'abc', '9007199254740993']) {
      type('Active seeds', bad)
      save()
      expect(screen.getByRole('alert').textContent, `no error for ${bad}`).not.toBe('')
    }
    expect(calls.some((c) => c.method === 'PUT')).toBe(false)
  })

  it('shows the line the server refused with', async () => {
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS }),
      saveSpeed: () => Promise.reject(new ApiError(400, 'invalid_setting', 'Active total must be at least Active downloads.')),
    } as unknown as Api
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('3')
    type('Active seeds', '9')
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('Active total must be at least Active downloads.')
  })

  it('saving twice quickly sends once', async () => {
    const { client, calls } = serverClient()
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('3')
    type('Active seeds', '9')
    const form = field('Active seeds').closest('form') as HTMLFormElement
    fireEvent.submit(form)
    fireEvent.submit(form)
    await screen.findByText('Saved.')
    expect(calls.filter((c) => c.method === 'PUT')).toHaveLength(1)
  })
})

describe('on a server that is too old', () => {
  const SESSION: SessionInfo = {
    version: '0.13.5',
    download_limit: 1_048_576,
    upload_limit: 0,
    download_rate: 0,
    upload_rate: 0,
    listen_addrs: [],
    torrents: 0,
    dht_nodes: 0,
  }
  const QUEUE = {
    active_downloads: 3,
    active_seeds: 5,
    active_limit: 500,
    dont_count_slow_torrents: true,
    inactive_down_rate: 2048,
    inactive_up_rate: 4096,
    startup_grace: 7,
    interval: 11,
  }

  function oldServer(session: SessionInfo = SESSION, queueFails = false) {
    const setSessionLimits = vi.fn(() => Promise.resolve())
    const setQueueSettings = vi.fn(() => (queueFails ? Promise.reject(new Error('queue refused')) : Promise.resolve()))
    const saveSpeed = vi.fn()
    const client = {
      settings: () => Promise.reject(new ApiError(404, null, 'the server answered 404')),
      session: () => Promise.resolve(session),
      queueSettings: () => Promise.resolve({ ...QUEUE }),
      setSessionLimits,
      setQueueSettings,
      saveSpeed,
    } as unknown as Api
    return { client, setSessionLimits, setQueueSettings, saveSpeed }
  }

  it('old_server_shows_too_old_and_speed_still_saves', async () => {
    // Review Focus 5: the line, and the engine routes, never the settings route.
    const fetchCalls: Call[] = []
    const fetchFn = (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      const method = init?.method ?? 'GET'
      fetchCalls.push({ method, url, body: init?.body ? JSON.parse(String(init.body)) : undefined })
      const answers: Record<string, [number, string]> = {
        'GET /api/v1/settings': [404, '{"error":{"code":"not_found","message":"not found"}}'],
        'GET /api/v1/session': [200, JSON.stringify(SESSION)],
        'GET /api/v1/session/queue': [200, JSON.stringify(QUEUE)],
      }
      const [status, body] = answers[`${method} ${url}`] ?? [204, '']
      return new Response(body === '' ? null : body, { status, headers: { 'content-type': 'application/json' } })
    }) as typeof fetch
    const client = createClient(fetchFn, () => 'tok', () => 0, () => {})
    render(<SpeedSection client={client} />)
    await screen.findByText(TOO_OLD)
    type('Download limit KiB/s', '2048')
    save()
    await screen.findByText('Saved.')
    const limits = fetchCalls.find((c) => c.method === 'PUT' && c.url === '/api/v1/session/limits')
    expect(limits?.body).toEqual({ download: 2_097_152, upload: null })
    expect(fetchCalls.some((c) => c.url === '/api/v1/settings/speed'), 'the settings route was used').toBe(false)
  })

  it('shows the values the engine routes hold', async () => {
    const { client } = oldServer()
    render(<SpeedSection client={client} />)
    await screen.findByText(TOO_OLD)
    expect(field('Download limit KiB/s').value).toBe('1024')
    expect(field('Active seeds').value).toBe('5')
  })

  it('save sends rates in bytes and keeps unknown queue fields', async () => {
    const { client, setSessionLimits, setQueueSettings, saveSpeed } = oldServer()
    render(<SpeedSection client={client} />)
    await screen.findByText(TOO_OLD)
    type('Download limit KiB/s', '2048')
    type('Active seeds', '8')
    save()
    await waitFor(() => expect(setQueueSettings).toHaveBeenCalledTimes(1))
    expect(setSessionLimits).toHaveBeenCalledWith(2_097_152, null)
    expect(setQueueSettings).toHaveBeenCalledWith({ ...QUEUE, active_seeds: 8 })
    expect(saveSpeed).not.toHaveBeenCalled()
  })

  it('an untouched rate is sent back exactly', async () => {
    const { client, setSessionLimits, setQueueSettings } = oldServer({ ...SESSION, download_limit: 1_500_000, upload_limit: 100 })
    render(<SpeedSection client={client} />)
    await screen.findByText(TOO_OLD)
    expect(field('Upload limit KiB/s').value, 'a nonzero limit read as 0').toBe('1')
    type('Active seeds', '8')
    save()
    await waitFor(() => expect(setQueueSettings).toHaveBeenCalledTimes(1))
    expect(setSessionLimits).toHaveBeenCalledWith(1_500_000, 100)
  })

  it('a failed queue save says the limits were applied', async () => {
    const { client, setSessionLimits } = oldServer(SESSION, true)
    render(<SpeedSection client={client} />)
    await screen.findByText(TOO_OLD)
    save()
    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toContain('The speed limits were applied; the queue counts were not')
    expect(setSessionLimits).toHaveBeenCalledTimes(1)
  })
})

const ALT_SPEED = {
  download_kib: 30,
  upload_kib: 5,
  active: false,
  schedule: { enabled: true, from: '22:00', to: '06:00', days: ['mon', 'fri'] },
}

/** The real client over a fake fetch that answers the alt-speed routes the way A3 does. */
function altServer(alt = ALT_SPEED, speed = SPEED) {
  const calls: Call[] = []
  const fetchFn = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const call = { method: init?.method ?? 'GET', url: String(input), body: init?.body ? JSON.parse(String(init.body)) : undefined }
    calls.push(call)
    if (call.method === 'PUT' && call.url === '/api/v1/settings/alt-speed') {
      return new Response(JSON.stringify({ speed, downloads: DOWNLOADS, alt_speed: call.body }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      })
    }
    const answered = call.method === 'PUT' ? (call.body as typeof SPEED) : speed
    return new Response(JSON.stringify({ speed: answered, downloads: DOWNLOADS, alt_speed: alt }), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    })
  }) as typeof fetch
  return { calls, client: createClient(fetchFn, () => 'tok', () => 0, () => {}) }
}

describe('the alternative limits', () => {
  it('speed_section_shows_and_saves_alternative_limits', async () => {
    const { client, calls } = altServer()
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('30')

    expect(screen.getByRole('heading', { name: 'Alternative limits' })).toBeTruthy()
    expect(field('Alternative download limit KiB/s').value).toBe('30')
    expect(field('Alternative upload limit KiB/s').value).toBe('5')
    expect(screen.getByRole('heading', { name: 'Schedule' })).toBeTruthy()
    expect((screen.getByLabelText('Switch on a schedule') as HTMLInputElement).checked).toBe(true)
    expect(field('From').value).toBe('22:00')
    expect(field('To').value).toBe('06:00')
    expect((screen.getByLabelText('Mon') as HTMLInputElement).checked).toBe(true)
    expect((screen.getByLabelText('Fri') as HTMLInputElement).checked).toBe(true)
    expect((screen.getByLabelText('Tue') as HTMLInputElement).checked).toBe(false)

    // Only the alternative half changed: one PUT, to the alt-speed route, with nothing else sent.
    type('Alternative download limit KiB/s', '40')
    save()
    await screen.findByText('Saved.')
    let puts = calls.filter((c) => c.method === 'PUT')
    expect(puts).toHaveLength(1)
    expect(puts[0].url).toBe('/api/v1/settings/alt-speed')
    expect(puts[0].body).toEqual({
      download_kib: 40,
      upload_kib: 5,
      active: false,
      schedule: { enabled: true, from: '22:00', to: '06:00', days: ['mon', 'fri'] },
    })

    // Both halves changed: the speed route first, then the alt-speed route.
    type('Download limit KiB/s', '64')
    type('Alternative upload limit KiB/s', '7')
    save()
    await waitFor(() => expect(calls.filter((c) => c.method === 'PUT')).toHaveLength(3))
    puts = calls.filter((c) => c.method === 'PUT').slice(-2)
    expect(puts[0].url).toBe('/api/v1/settings/speed')
    expect(puts[1].url).toBe('/api/v1/settings/alt-speed')
    expect(puts[1].body).toEqual({
      download_kib: 40,
      upload_kib: 7,
      active: false,
      schedule: { enabled: true, from: '22:00', to: '06:00', days: ['mon', 'fri'] },
    })
  })

  it('a_schedule_without_days_is_refused_in_the_form', async () => {
    const saveAltSpeed = vi.fn()
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, alt_speed: ALT_SPEED }),
      saveSpeed: () => Promise.reject(new Error('speed must not be sent')),
      saveAltSpeed,
    } as unknown as Api
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('30')
    fireEvent.click(screen.getByLabelText('Mon'))
    fireEvent.click(screen.getByLabelText('Fri'))
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('Choose at least one day.')
    expect(saveAltSpeed, 'a schedule with no day was sent').not.toHaveBeenCalled()
  })

  it('a_loaded_schedule_without_days_does_not_stop_a_save_of_the_normal_limits', async () => {
    const loaded = { ...ALT_SPEED, schedule: { ...ALT_SPEED.schedule, days: [] } }
    const saveSpeed = vi.fn().mockResolvedValue({ speed: { ...SPEED, download_kib: 2048 }, downloads: DOWNLOADS })
    const saveAltSpeed = vi.fn()
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, alt_speed: loaded }),
      saveSpeed,
      saveAltSpeed,
    } as unknown as Api
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('1024')
    type('Download limit KiB/s', '2048')
    save()
    await waitFor(() => expect(saveSpeed, 'the normal limits were not sent').toHaveBeenCalledTimes(1))
    expect(screen.queryByText('Choose at least one day.')).toBeNull()
    expect(saveAltSpeed, 'the untouched alternative half was sent').not.toHaveBeenCalled()
  })

  it('an_old_server_without_alt_speed_hides_the_alternative_fields_and_speed_still_saves', async () => {
    const { client, calls } = serverClient()
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('3')
    expect(screen.queryByRole('heading', { name: 'Alternative limits' })).toBeNull()
    expect(screen.queryByRole('heading', { name: 'Schedule' })).toBeNull()
    type('Download limit KiB/s', '64')
    save()
    await screen.findByText('Saved.')
    const puts = calls.filter((c) => c.method === 'PUT')
    expect(puts).toHaveLength(1)
    expect(puts[0].url).toBe('/api/v1/settings/speed')
  })
})

describe('the save round', () => {
  it('a_failed_speed_save_does_not_send_the_alt_save', async () => {
    const saveSpeed = vi.fn().mockRejectedValue(new ApiError(400, 'invalid_setting', 'Active total must be at least Active downloads.'))
    const saveAltSpeed = vi.fn()
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, alt_speed: ALT_SPEED }),
      saveSpeed,
      saveAltSpeed,
    } as unknown as Api
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('30')
    type('Download limit KiB/s', '64')
    type('Alternative download limit KiB/s', '40')
    save()
    expect((await screen.findByRole('alert')).textContent).toBe('Active total must be at least Active downloads.')
    expect(saveSpeed, 'the speed save was not sent').toHaveBeenCalledTimes(1)
    expect(saveAltSpeed, 'the alt save went out although the first one failed').not.toHaveBeenCalled()
  })

  it('a_failed_alt_save_shows_partial_success_and_the_retry_sends_only_the_alt_half', async () => {
    const applied = { speed: { download_kib: 64, upload_kib: null, active_downloads: 3, active_seeds: 5, active_total: 500 }, downloads: DOWNLOADS, alt_speed: ALT_SPEED }
    const saveSpeed = vi.fn().mockResolvedValue(applied)
    const saveAltSpeed = vi.fn().mockRejectedValueOnce(new ApiError(400, 'invalid_setting', 'Choose at least one day.'))
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, alt_speed: ALT_SPEED }),
      saveSpeed,
      saveAltSpeed,
    } as unknown as Api
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('30')
    type('Download limit KiB/s', '64')
    type('Alternative download limit KiB/s', '40')
    save()
    expect((await screen.findByRole('alert')).textContent).toBe(
      'The speed limits were applied; the alternative limits were not: Choose at least one day.',
    )
    expect(saveSpeed).toHaveBeenCalledTimes(1)
    expect(saveAltSpeed).toHaveBeenCalledTimes(1)
    // The speed half was applied, so the retry sends only the alt half.
    save()
    await screen.findByText('Saved.')
    expect(saveSpeed, 'the retry sent the speed half again').toHaveBeenCalledTimes(1)
    expect(saveAltSpeed, 'the retry did not send the alt half').toHaveBeenCalledTimes(2)
  })

  it('a_save_on_an_untouched_form_sends_nothing_and_shows_no_saved', async () => {
    const { client, calls } = serverClient()
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('3')
    save()
    await act(async () => {
      for (let round = 0; round < 20; round += 1) await Promise.resolve()
    })
    expect(calls.filter((c) => c.method === 'PUT')).toHaveLength(0)
    expect(screen.queryByText('Saved.')).toBeNull()
  })

  it('an_emptied_time_is_refused_in_the_form', async () => {
    const saveAltSpeed = vi.fn()
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, alt_speed: ALT_SPEED }),
      saveAltSpeed,
    } as unknown as Api
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('30')
    for (const name of ['From', 'To']) {
      type(name, '')
      save()
      expect((await screen.findByRole('alert')).textContent).toBe('Write the time as HH:MM, from 00:00 to 23:59.')
      expect(field(name).getAttribute('aria-invalid'), `${name} was not marked`).toBe('true')
      type(name, name === 'From' ? '22:00' : '06:00')
    }
    expect(saveAltSpeed, 'an empty time was sent').not.toHaveBeenCalled()
  })

  it('an_edit_typed_while_the_speed_save_is_out_is_kept', async () => {
    let answer: (value: unknown) => void = () => {}
    const saveSpeed = vi.fn(() => new Promise((resolve) => void (answer = resolve)))
    let entry: (() => DirtyEntry) | null = null
    const registry = { register: (next: (() => DirtyEntry) | null) => void (entry = next) }
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, alt_speed: ALT_SPEED }),
      saveSpeed,
    } as unknown as Api
    render(
      <SectionDirtyContext.Provider value={registry}>
        <SpeedSection client={client} />
      </SectionDirtyContext.Provider>,
    )
    await screen.findByDisplayValue('30')
    type('Download limit KiB/s', '64')
    save()
    await waitFor(() => expect(saveSpeed).toHaveBeenCalledTimes(1))
    // Typed while the save is out.
    type('Active seeds', '9')
    await act(async () => answer({ speed: { ...SPEED, download_kib: 64 }, downloads: DOWNLOADS, alt_speed: ALT_SPEED }))
    expect(field('Active seeds').value).toBe('9')
    expect(field('Download limit KiB/s').value).toBe('64')
    expect(entry!().dirty).toBe(true)
    expect(screen.queryByText('Saved.')).toBeNull()
    // Typed back to what was saved, nothing is unsaved: the answer is what is saved now.
    type('Active seeds', '5')
    expect(entry!().dirty).toBe(false)
  })

  it('an_edit_typed_while_the_alt_save_is_out_is_kept', async () => {
    let answer: (value: unknown) => void = () => {}
    const saveAltSpeed = vi.fn(() => new Promise((resolve) => void (answer = resolve)))
    let entry: (() => DirtyEntry) | null = null
    const registry = { register: (next: (() => DirtyEntry) | null) => void (entry = next) }
    const client = {
      settings: () => Promise.resolve({ speed: SPEED, downloads: DOWNLOADS, alt_speed: ALT_SPEED }),
      saveAltSpeed,
    } as unknown as Api
    render(
      <SectionDirtyContext.Provider value={registry}>
        <SpeedSection client={client} />
      </SectionDirtyContext.Provider>,
    )
    await screen.findByDisplayValue('30')
    type('Alternative download limit KiB/s', '40')
    save()
    await waitFor(() => expect(saveAltSpeed).toHaveBeenCalledTimes(1))
    // Typed while the save is out.
    type('Alternative upload limit KiB/s', '7')
    await act(async () =>
      answer({ speed: SPEED, downloads: DOWNLOADS, alt_speed: { ...ALT_SPEED, download_kib: 40 } }),
    )
    expect(field('Alternative upload limit KiB/s').value).toBe('7')
    expect(field('Alternative download limit KiB/s').value).toBe('40')
    expect(entry!().dirty).toBe(true)
    expect(screen.queryByText('Saved.')).toBeNull()
    type('Alternative upload limit KiB/s', '5')
    expect(entry!().dirty).toBe(false)
  })

  it('days_clicked_as_sun_then_mon_are_sent_in_canonical_order', async () => {
    const { client, calls } = altServer()
    render(<SpeedSection client={client} />)
    await screen.findByDisplayValue('30')
    fireEvent.click(screen.getByLabelText('Mon'))
    fireEvent.click(screen.getByLabelText('Fri'))
    fireEvent.click(screen.getByLabelText('Sun'))
    fireEvent.click(screen.getByLabelText('Mon'))
    save()
    await screen.findByText('Saved.')
    const put = calls.find((c) => c.method === 'PUT' && c.url === '/api/v1/settings/alt-speed')
    expect(put, 'the alt save was not sent').toBeDefined()
    expect((put!.body as { schedule: { days: string[] } }).schedule.days).toEqual(['mon', 'sun'])
  })
})
