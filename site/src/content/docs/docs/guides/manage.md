---
title: Manage & curate
description: Curate an archive in the browser, on a workstation or behind an authenticating proxy, with users.yaml deciding who may change what.
---

The ordinary site doubles as an editable **workroom**. For anyone allowed to change the archive, the same pages gain curation controls, marked by a manila band across the top of the page and manila edit buttons, so you can add archives and curate collections in place without the command line:

```bash
indice serve        # http://127.0.0.1:8080
```

On a workstation that is the whole setup. Whoever reaches the port is the operator, so there is no login and no roster. On a server, `users.yaml` decides who may change what, and a visitor who is not listed sees the reading room.

![The indice homepage as a curator sees it: a clay "MANAGE" chip in the app bar, a clay accent throughout, and a "+ New collection" button above the collection cards](../../../../assets/docs/workroom-home.png)

What the controls are:

- **The homepage.** Its collection list gains a **+ New collection** button, and each card an **Edit** affordance. An empty instance shows "add your first archive."
- **Each collection page** gains **Edit collection** (the finding-aid form: description, creator, dates, rights, subjects, narrative) and **+ Add crawls**. If a language model is configured, the form can [draft a description](/docs/guides/drafting/) for you to review. The form also has a **Search every file when replaying** box; see below.
- **Add crawls** (the accession desk). Upload a `.wacz` from your computer, or give indice an `http(s)://` URL. Indexing runs in the background with live progress; when it finishes the crawl is searchable immediately (the server hot-reloads its reader, so no restart is needed). Uploaded files are copied into `<home>/archive/`; a URL is streamed in place. Admins also get a Browsertrix or Archive-It source tab when the server has that service's credentials: browse the configured account and pick crawls to import, with the same live progress. These act through the server's own credentials, so curators don't see them.
- **The replay viewer** gains a **Notes** panel for [annotating](/docs/guides/annotations/) a page or a selected passage. Notes are public to read but only signed-in users can write them.

![The Edit collection finding-aid form: name (fixed), description, creator, dates, curator, rights, comma-separated subjects, and a Markdown narrative field, with a Save changes button](../../../../assets/docs/edit-collection.png)

![The Add crawls accession desk: a collection selector and source tabs (Upload, URL, Browsertrix, and Archive-It) with an upload field under the Upload tab](../../../../assets/docs/add-crawls.png)

### Search every file when replaying

When a page is replayed, its stylesheets, scripts and images are often in a different WACZ from the page itself. For a collection, ReplayWeb.page looks for them in the page's own file and then in at most three others: the first files of the page's crawl, if Browsertrix wrote that crawl into several files, or else three files of the collection that may belong to other crawls. So in a collection of many files, some pages can replay unstyled or with images missing, as when one site's captures are split across crawls by host name.

Ticking **Search every file when replaying** on the collection's Edit form makes replay look in every file of the collection instead. Everything that was archived is found, but the first page a reader opens takes longer, because ReplayWeb.page opens every file before showing it: about 20 seconds for a 14-file collection streamed from cloud storage. Later pages in the same visit are quicker. Turn it on for a collection whose pages replay unstyled, and leave it off for one with many files that replays well.

:::note[Adding by reference means a URL]
The accession desk takes an `http(s)://` URL, not a path on the server's disk, in either shape.

A path would let a curator make the server read any `.wacz` it can reach and file it into a collection they can read back, and on a server a curator may be someone you approved rather than someone you know. On a workstation it would buy nothing: the file is already on the disk, and `indice index /path/to.wacz` is a shorter route than a web form. That command is how a mounted archive volume is accessioned.

A URL also has to resolve to a **public** address once indice runs behind an auth proxy, so a curator cannot point the server at your internal network. If you serve WACZs from an internal host, start indice with `--allow-internal-fetch`. You also need it if this machine reaches the internet only through an HTTP proxy: a proxy resolves the address itself, so indice cannot check where the fetch lands and declines to use one rather than let the check pass silently. The check does not apply to Browsertrix and Archive-It imports: those hosts come from the environment, never from a request.
:::

These routes are always mounted, and indice checks each request against the caller's role ([below](#who-can-do-what)), so an anonymous visitor gets a `403` rather than a `404`.

## Language

The workroom follows the same rule as the rest of the site: each curator sees it in the first language their browser asks for that indice has (English or Italian), and otherwise in the instance's [`site.language`](/docs/reference/configuration/#interface-language). There is no switch on the page; a curator who wants the other language changes their browser's preferred language. Error messages from the workroom are in the same language, though the technical detail they quote from an underlying failure stays as that failure reported it.

What curators write (collection names, finding aids, notes) is shown as written, in whatever language they wrote it. A [drafted description](/docs/guides/drafting/) is the exception to "the browser decides": it is written in `site.language`, because it becomes part of the collection's record and should not change language with whoever pressed the button.

## On a workstation

`indice serve` bound to `127.0.0.1`, which is the default, trusts every caller: you are the only one who can reach it, so you are the admin and there is no login. indice does not read `users.yaml` here, so a roster you write on a workstation has no effect.

Because it trusts everything, indice **refuses to start** on a non-loopback address with no auth proxy configured, rather than putting an unauthenticated write surface on the network.

Replay runs on the next port, `127.0.0.1:8081`, because archived pages run their own JavaScript and a different port is a different origin to the browser: script on it cannot act as you. There is nothing to set up. If that port is taken, `indice serve` says so; pick another with `--replay-bind`.

:::caution[A loopback port is not a user boundary]
"Whoever reaches the port" is literal. Another account on the machine reaches it: `curl -X POST http://127.0.0.1:8080/api/collections/x/delete` from a second shell deletes the collection. So does anyone at the far end of an `ssh -L`, and so does every peer of your tailnet the moment you point `tailscale serve` at it.

indice does not try to tell them apart, and the [threat model](https://github.com/edsu/indice/blob/main/DESIGN.md#threat-model) explains why: a check on the `Host` header is bypassable, because any client that is not a browser sets `Host` to whatever it likes. Such a check would refuse an honest tunnel and let a dishonest client through.

A workstation does check `Host` for one thing: a browser cannot set it, so a workstation answers only to `localhost`, `127.0.0.1` or `[::1]`. That stops a web page you visit from pointing its own name at your machine (DNS rebinding) and reading your archive. It also means a browser reaching the workstation through `tailscale serve`, which sends the tailnet name, is refused. Use `ssh -L`, which keeps `localhost`, or run a server.

A loopback bind keeps indice off the network and promises nothing more. Run it as a server if the machine is shared, or if anything you do not control can reach that port.
:::

## On a server (forward-auth)

To offer management to real users over the network, run indice behind a reverse proxy that authenticates the request and sets two headers: the caller's identity, and a shared secret. Caddy and nginx both do this, with a login service such as [oauth2-proxy](https://oauth2-proxy.github.io/oauth2-proxy/) or [Authelia](https://www.authelia.com/) alongside them, which is what the [shipped stack](/docs/guides/deploy/) wires up.

Anything that can set both headers qualifies. The secret rules out some options: `tailscale serve` forwards its own identity headers but gives you no way to add a static secret, so it needs a real proxy behind it rather than replacing one.

```bash
indice serve \
  --bind 127.0.0.1:8080 \
  --auth-proxy-header X-Forwarded-Email \
  --auth-proxy-secret "$INDICE_AUTH_PROXY_SECRET" \
  --site-url https://archive.example.org \
  --replay-url https://replay.archive.example.org
```

- **`--auth-proxy-header`** is the header your proxy injects with the authenticated identity (e.g. `X-Forwarded-Email` for oauth2-proxy, `Remote-Email` for Authelia).
- **`--site-url`** (or `INDICE_SITE_URL`) is the address readers use for the site. Writes are accepted only from pages at that address, and a server will not start without it; see [Cross-site protection](#cross-site-protection).
- **`--replay-url`** (or `INDICE_REPLAY_URL`) is the hostname replay is served on, which your proxy sends to indice's replay listener (`127.0.0.1:8081` here). A server will not start without one; [Deploy](/docs/guides/deploy/#replay-gets-a-hostname-of-its-own) explains why, and how to choose it.
- **`--auth-proxy-secret`** (or the `INDICE_AUTH_PROXY_SECRET` env var) is a random secret your **proxy** must send in the `X-Indice-Auth-Secret` header. It is a static header you set in the proxy config, *not* something your identity provider sends. indice trusts the identity header only when the secret comes with it: a client that forges `X-Forwarded-Email`, or any request that didn't come through the proxy, lacks the secret and gets a `403`.

Every write must carry both the identity header and the secret; anything else is rejected. Reading is not gated, so search, browse and replay stay open to anyone.

## Who can do what

Your proxy decides **who gets in**. indice decides **what they can do**, using three roles:

| Role | Can |
|---|---|
| **Reader** | Read everything public. This is anonymous visitors, and anyone signed in who isn't on the roster. The [site tagline](/docs/reference/configuration/#site-name-and-tagline) is the place to say how to ask for more. |
| **Curator** | Accession and describe: create collections, add crawls by URL or upload, edit finding aids, and annotate. Delete **crawls they added** and **their own** notes. |
| **Admin** | Everything a curator can, plus the irreversible things and acting as the instance: delete a crawl, delete a collection, moderate anyone's notes, and import from Browsertrix or Archive-It using the server's credentials. |

In short: **curators add and describe; admins remove, moderate, and act as the instance.**

"You can delete what you created" reads well until someone else adds forty crawls to a collection you made, then deleting "yours" destroys their work. So ownership governs **crawls**, which belong to whoever accessioned them, while removing a whole **collection** stays an admin act.

indice records who added each crawl, so a curator can undo their own mis-upload without waiting for an admin. A crawl with no recorded owner, such as one added from the command line, is nobody's, so only an admin can remove it.

### Setting roles

Roles live in `<home>/users.yaml`. A server requires it; a workstation ignores it.

```yaml
users:
  - id: alice@example.org
    name: Alice Ramírez      # shown publicly; omit to derive one from the id
    role: admin              # admin | curator | reader (default: curator)
  - id: jun@example.org
    aliases: [j.tanaka@old.example.org]   # prior addresses, so they keep their notes
```

Listed people get their role. Anyone else who signs in is a **reader**, with no more power than an anonymous visitor. An empty list (`users: []`) means nobody may write; that is how you run a public read-only archive.

Put your own identity in it, or you will have locked yourself out of your own archive. indice logs which roles it loaded at startup.

**Changes take effect without a restart.** indice checks whether the file has moved and re-reads it when it has, so approving a colleague is one line in a file you can commit and diff.

:::caution[A server will not start without it]
With no `users.yaml` at all, every user your proxy authenticates is an **admin**. That is right on a workstation, where you are the only caller. On a server it means the first stranger your identity provider admits can delete the archive, so indice refuses to start and tells you what to write. There is no flag to skip it.

A reload only replaces a good roster with another good one. If the file becomes malformed mid-edit, or is deleted, indice keeps the roster already in force and logs the error, because falling back to "no file" would promote everyone signed in.

One thing the roster does *not* hand out even when it is absent: moderation. Notes stay **author-only** under the permissive default: only an admin named in the roster may delete someone else's note.
:::

:::caution[Identities aren't passwords]
`users.yaml` grants privilege to an identity your proxy has already verified. It is not a credential store: indice never sees or checks a password. Anyone who can make your proxy emit `alice@example.org` is Alice, as far as indice is concerned.
:::

A signed-in admin or curator gets the edit-in-place controls everywhere, including the public pages. That works as long as your proxy forwards the identity on **every** request rather than only on `/manage` and the write APIs, which is what the shipped `Caddyfile` does.

If your proxy gates only the management routes, browsers will not send its credentials to the public pages, and the chrome would vanish there. For that case indice also sets a small **signed, display-only session cookie** (HMAC'd with the shared secret) at login and reads it on those pages. The cookie only drives *rendering*. Pages served without an identity show a **Log in** link (it points at the gated `/manage/login`, so following it trips the proxy's login; after a redirect-based login you may come back to the homepage rather than the page you left). A **Log out** button clears the display cookie (a button rather than a link because logging out changes state, so it is a POST and covered by the same-origin check). If logging out returns *cross-site request blocked*, that is the same-origin check: `--site-url` is not the address your browser is using. Logging out clears both indice's display cookie and the proxy's session when `INDICE_LOGOUT_REDIRECT` points at your provider's sign-out URL, which the [shipped stack](/docs/guides/deploy/) sets for you.

## Cross-site protection

Management writes are refused unless the request came from indice's own pages. indice compares the browser's `Origin`, which page script cannot set or change, against the site's own address: `--site-url` on a server, the loopback address on a workstation. It falls back to `Sec-Fetch-Site` when a request carries no `Origin`, so a form on some other website can't drive your signed-in browser into deleting a collection. This applies on a workstation too: a loopback bind is not a boundary a browser respects. While indice is running, any page you visit can reach `127.0.0.1`. [Securing a server](/docs/guides/security/#requests-from-other-websites) covers this, framing, and the rest of what a public server defends.

:::note[Replay runs on an origin of its own]
A replayed page runs its own archived JavaScript, which is replay's job. indice serves replay from a second listener, on its own origin, so that script is cross-site to indice like any other website's: a write it attempts is refused by this same check, and it cannot reach the page around it. On a workstation that listener is the next loopback port; a server gives it a hostname of its own (see [Deploy](/docs/guides/deploy/#replay-gets-a-hostname-of-its-own)).

A capture's script can still read other captures replayed in the same browser, since they share the replay origin. Weigh that if one instance holds both captures from sources you do not control and material that is not public.
:::

Requests with no `Origin` header at all are allowed, which is what keeps `curl` and scripts working. That's safe because browsers *always* send `Origin` on a cross-origin write, so its absence means the caller isn't a browser and has no ambient credentials to ride on.

A workstation needs no configuration for this. A server is told its public address, and will not start without it:

```bash
indice serve --site-url https://archive.example.org   # or INDICE_SITE_URL
```

If you get a `403` mentioning a cross-site request when using the workroom normally, that address is not the one your browser is using: the message names both the `Origin` it saw and the site address it compared against.

### Deploy checklist

- Bind indice to loopback and have the proxy connect to it there, so nothing but the proxy can reach the port.
- Configure the proxy to **strip any client-supplied** identity header on inbound requests before setting its own, so a client can't smuggle one in. (The shared secret is your backstop if this is ever missed.)
- Set the static `X-Indice-Auth-Secret` header in the proxy, and terminate TLS there.
- Pass the site's public URL as `--site-url`, so the cross-site check compares with the address the browser sees.
- Give replay its own hostname, proxied to the replay listener with no login and both identity headers stripped, and pass it as `--replay-url`.

One more, easy to miss: **forward the identity on every request, including the ordinary pages.** indice draws the workroom chrome on the homepage for a signed-in curator, so it needs to know who you are there too.

A sample config here would drift out of step with the real one, so read the [shipped `Caddyfile`](https://github.com/edsu/indice/blob/main/Caddyfile) instead; it is commented. [Deploy & run](/docs/guides/deploy/) sets out the contract your own proxy has to satisfy.
