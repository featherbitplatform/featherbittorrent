/**
 * The Download control of the update notice: the one link the page opens for the person.
 *
 * In a browser it is an anchor: the checked link, a new tab, and `noopener noreferrer`, because the
 * tab it opens gets no reference back to the page. Under an {@link ExternalLinkContext} provider -
 * only the desktop app provides one - there is no new tab to open: the control is a button that
 * hands the checked link to the shell, which opens the system browser. The address is checked
 * either way: a server's string never reaches the DOM unjudged ({@link releaseLink}).
 *
 * @module components/DownloadLink
 */
import { useContext } from 'react'
import { ExternalLinkContext, releaseLink } from '../updates'
import Button from './Button'

export interface DownloadLinkProps {
  /** The release page's address as the server answered it; checked through `releaseLink`. */
  url: string
}

/** The control the notice row offers: `Download`, opening the release page. */
export default function DownloadLink({ url }: DownloadLinkProps) {
  const openExternal = useContext(ExternalLinkContext)
  const href = releaseLink(url)
  if (openExternal !== null) {
    return (
      <Button variant="secondary" size="sm" onClick={() => openExternal(href)}>
        Download
      </Button>
    )
  }
  return (
    <a
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      className="inline-flex min-h-9 cursor-pointer items-center justify-center rounded-control border border-rule bg-raised px-3 text-[13px] font-medium text-strong hover:bg-ink-700"
    >
      Download
    </a>
  )
}