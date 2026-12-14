/**
 * The one address the update notice may open, and the way an app opens it.
 *
 * The server's answer carries the release page's address it found, and a page must not put a
 * server's string into an `href` unjudged: a look-alike host, a query, a fragment, plain `http`, a
 * login in the address or a `javascript:` script would otherwise travel as the link a person
 * clicks. {@link releaseLink} keeps a link only when it is a release's own page: the project's
 * releases directory latest page, or one release's tag page, and answers the fallback latest page
 * for anything else - a download's asset among them - the same rule the server's own
 * `update::release_link` applies, so what the page opens and what the check judged are the same
 * kind of address.
 *
 * {@link ExternalLinkContext} is how the desktop app opens an outside link: the shell hands the
 * page a function that opens the system browser, and the Download control calls it with the checked
 * link instead of navigating. The context is `null` in a browser, where the control is an anchor
 * that opens the link in a new tab on its own; the desktop app provides a value in its own task.
 *
 * @module updates
 */
import { createContext } from 'react'

/** The releases directory every plain release page lives under. */
const RELEASES_PREFIX = 'https://github.com/featherbitplatform/featherbittorrent/releases/'

/** The page opened instead of a link that is not a plain release page: the releases directory's own latest page. */
export const LATEST_RELEASE_URL = `${RELEASES_PREFIX}latest`

/** The path a plain release page carries under the host, without its leading slash. */
const RELEASES_PATH = 'featherbitplatform/featherbittorrent/releases/'

/**
 * A control character in the raw text: C0, DEL and the C1 range, which the Rust side refuses as
 * `char::is_control`. The parser either strips them or hides them behind a prefix that looks
 * right, so the raw text is refused before it is parsed.
 */
// The regex is about control characters by definition.
// eslint-disable-next-line no-control-regex
const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f-\u009f]/u

/**
 * A whitespace character in the raw text, which the Rust side refuses as `char::is_whitespace`:
 * `\s` plus U+0085, which JS's `\s` does not cover.
 */
const WHITESPACE = /[\s\u0085]/u

/**
 * The release page to open for a link GitHub spelled: the parsed, normalised address when it is a
 * release's own page - the latest page, or `tag/` plus exactly one segment - and
 * {@link LATEST_RELEASE_URL} for anything else, a download's asset among them. The raw text is
 * refused before it is parsed the way the Rust side refuses it there: control characters,
 * whitespace, and a `?` or `#` that leaves an empty query or fragment. The kept link is the form
 * the checks judged, never the raw text: a character the parser encodes (a quote) comes back
 * encoded, so what the page opens - or what the desktop app hands to a system opener - is what was
 * checked. The checks run on the parsed address as well as the raw one, because the parser folds
 * `..` segments into the path and the raw text can hide a way out behind a prefix that looks right.
 */
export function releaseLink(url: string): string {
  if (CONTROL_CHARACTERS.test(url) || WHITESPACE.test(url)) return LATEST_RELEASE_URL
  // An empty query or fragment: the Rust side's `query()` and `fragment()` answer `Some("")` for a
  // trailing `?` or `#` and are refused, while `search` and `hash` here read as empty strings and
  // would keep the mark in the `href`.
  if (url.includes('?') || url.includes('#')) return LATEST_RELEASE_URL
  if (!url.startsWith(RELEASES_PREFIX)) return LATEST_RELEASE_URL
  let parsed: URL
  try {
    parsed = new URL(url)
  } catch {
    return LATEST_RELEASE_URL
  }
  if (parsed.protocol !== 'https:') return LATEST_RELEASE_URL
  if (parsed.hostname !== 'github.com') return LATEST_RELEASE_URL
  if (parsed.username !== '' || parsed.password !== '') return LATEST_RELEASE_URL
  if (parsed.search !== '' || parsed.hash !== '') return LATEST_RELEASE_URL
  // The parsed path, not the raw one: `releases/../../other` parses to a path that leaves the
  // releases directory, and the raw prefix check above does not see that.
  if (!parsed.pathname.startsWith(`/${RELEASES_PATH}`)) return LATEST_RELEASE_URL
  // Only a release's own page: the latest page, or `tag/` plus exactly one segment. A download's
  // asset, `new`, a tag page with something after the tag, or the directory itself is the
  // fallback, the way the Rust side rules them: the notice links to a page, and nothing is
  // downloaded.
  const rest = parsed.pathname.slice(`/${RELEASES_PATH}`.length)
  if (rest !== 'latest' && !/^tag\/[^/]+$/.test(rest)) return LATEST_RELEASE_URL
  return parsed.href
}

/**
 * How this page opens an outside link: `null` is a browser, and the Download control is then an
 * anchor that opens the checked link in a new tab. A value - which only the desktop app provides -
 * is the shell's own way of opening the system browser, and the control calls it with the checked
 * link instead of navigating.
 */
export const ExternalLinkContext = createContext<((url: string) => void) | null>(null)