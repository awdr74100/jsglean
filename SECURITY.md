# Security Policy

## Reporting a vulnerability

Please do not open a public issue. Use
[private vulnerability reporting](https://github.com/awdr74100/jsglean/security/advisories/new)
instead, and keep the report private until a fix is released.

Only the latest version receives security fixes.

## What jsglean is meant to hold to

Everything it fetches comes from a site it does not trust.

- **Scripts are never run.** They are read as text.
- **A script cannot take the program down.** Scripts are parsed in a child
  process. One that overflows its stack or takes too long is only scanned for
  the paths it writes out.
- **Work is bounded.** Scripts are cut at 16 MiB, a page has a request budget
  (`-max-requests`, redirects included), and reading has a memory limit
  (`-max-memory`). The memory limit is sampled, so it can be passed for a moment.
  There is no limit on time unless `-max-time` is given.
- **Headers stay on the page's site.** `-H` headers go to its registrable
  domain only, and never over HTTP when the page was given as HTTPS.
- **A public page cannot reach a private network.** Requests for it to
  loopback, private, link-local (cloud metadata included), shared and reserved
  addresses are refused, by the address connected to and not only by name.
- **Only GET requests are sent**, for pages and scripts, at most `-rate` a
  second to a host. A route that was found is never requested.

Limits of these:

- Through a proxy, only the proxy is connected to. Hosts that are private by
  how they are written are still refused; a public-looking name that the proxy
  resolves to a private address cannot be told.
- A page that is itself on a private address may load scripts from others.

A way to break any of these is a vulnerability; please report it.
