import { describe, expect, it } from 'vitest'
import { foldersTo, isInside } from './paths'

describe('folder path helpers', () => {
  it('isInside handles POSIX roots and path boundaries', () => {
    expect(isInside('/srv/downloads', '/srv/downloads')).toBe(true)
    expect(isInside('/srv/downloads', '/srv/downloads/music')).toBe(true)
    expect(isInside('/srv/downloads', '/srv/downloads-wide')).toBe(false)
    expect(isInside('/', '/srv/downloads-wide')).toBe(true)
    expect(isInside('/', '/')).toBe(true)
    expect(isInside('/srv/downloads/', '/srv/downloads/music')).toBe(true)
  })

  it('isInside handles Windows drive roots', () => {
    expect(isInside('C:\\', 'C:\\Users\\ann')).toBe(true)
    expect(isInside('C:\\', 'C:\\')).toBe(true)
    expect(isInside('C:\\', 'D:\\Users\\ann')).toBe(false)
    expect(isInside('C:\\downloads', 'C:\\downloads\\music')).toBe(true)
    expect(isInside('C:\\downloads', 'C:\\downloads-wide')).toBe(false)
  })

  it('foldersTo builds the chain with childPath for POSIX and Windows', () => {
    expect(foldersTo('/', '/mnt/usb/x')).toEqual(['/', '/mnt', '/mnt/usb', '/mnt/usb/x'])
    expect(foldersTo('/home/ann/dl', '/home/ann/dl')).toEqual(['/home/ann/dl'])
    expect(foldersTo('/data', '/data/a\\b')).toEqual(['/data', '/data/a\\b'])
    expect(foldersTo('C:\\', 'C:\\Users\\ann')).toEqual(['C:\\', 'C:\\Users', 'C:\\Users\\ann'])
    expect(foldersTo('/srv/downloads', '/srv/downloads-wide')).toEqual([])
  })
})
