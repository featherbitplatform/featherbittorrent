/**
 * What the player can open, tested at the one place the rule lives.
 *
 * The rule was the Files tab's own until the list needed it too, so the cases here are the ones
 * that tab already had to get right: the five video suffixes, matched whatever case the torrent
 * spelled them in, and the BEP 47 pad files left out because a pad file is padding rather than a
 * file. A path that merely contains a suffix (`movie.mp4.bak`) is not one of them: the ending is
 * what counts.
 *
 * @module playable.test
 */
import { expect, it } from 'vitest'
import { isPlayablePath, playableFiles } from './playable'
import type { FileInfo } from './api/client'

/** One file of a torrent, whole unless the case says otherwise. */
function file(index: number, path: string, over: Partial<FileInfo> = {}): FileInfo {
  return {
    index,
    path,
    len: 1_000,
    downloaded: 1_000,
    pad: false,
    priority: 'normal',
    ...over,
  }
}

it('playable files are the video suffixes, case-insensitive, without pad files', () => {
  const files = [
    file(0, 'Movie.MKV'),
    file(1, 'readme.txt'),
    file(2, 'trailer.mp4'),
    // Padding that happens to end like a video: never written to disk, so never played.
    file(3, 'bonus.mkv', { pad: true }),
    file(4, 'clip.WebM'),
    file(5, 'extras/movie.mov'),
    file(6, 'phone.m4v'),
    file(7, 'soundtrack.flac'),
    file(8, 'movie.mp4.bak'),
  ]

  expect(
    playableFiles(files).map((entry) => entry.index),
    'the playable files are not the video files, in file order, with the pads left out',
  ).toEqual([0, 2, 4, 5, 6])

  // The same rule the Files tab asks per row, so a torrent's Play button and its file's Play
  // button can never disagree about which files exist.
  expect(isPlayablePath('A.MP4'), 'a capitalised suffix was not recognised').toBe(true)
  expect(isPlayablePath('movie.mp4.bak'), 'a suffix in the middle of a name counted as the ending').toBe(
    false,
  )
  expect(isPlayablePath('folder'), 'a folder was taken for a video').toBe(false)
})

it('an answer that is not a file list has no playable files', () => {
  // The server's answer is remote input, and a build that does not send what the document says is
  // not a reason to take the page down: anything that is not a file list reads as no files.
  const malformed = [
    null,
    {},
    'not a file',
    42,
    { path: 7 },
    { path: 'movie.mkv' },
    file(1, 'trailer.mp4'),
  ]
  expect(
    playableFiles(malformed as unknown as FileInfo[]).map((entry) => entry.path),
    'a malformed answer was not read as the files that are really files',
  ).toEqual(['movie.mkv', 'trailer.mp4'])

  expect(playableFiles(null as unknown as FileInfo[]), 'null was not an empty file list').toEqual([])
  expect(playableFiles({} as unknown as FileInfo[]), 'an object was not an empty file list').toEqual(
    [],
  )
  expect(
    playableFiles('nope' as unknown as FileInfo[]),
    'a string was not an empty file list',
  ).toEqual([])
})
