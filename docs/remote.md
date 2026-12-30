# Remote access

Open gridterm's terminals from your phone, tablet or another computer, through
a Cloudflare Tunnel. You see the same tabs as on your desktop, live. You can
watch them, take control and type, and get a notification when a pane needs
you.

Nothing listens on your network. `gridterm-remote` listens on `127.0.0.1`
only, and `cloudflared` connects out to Cloudflare. To get in, a person needs
three things:

1. **A Cloudflare Access sign-in** with an email address you allowed. Cloudflare
   checks it before anything reaches your computer.
2. **The same check again on your computer.** `gridterm-remote` verifies
   Cloudflare's signed token on every request and WebSocket (signature,
   audience, issuer, expiry) and checks the email against its own list.
3. **A passkey** on a device you added, using Face ID, a fingerprint or a PIN.
   A stolen Cloudflare session alone is not enough.

Remote access is off until you turn it on with the **Remote** button in
gridterm's header bar, and it shows on the desktop while it is used.

## What you need

- A domain on Cloudflare (the free plan is fine) and a Cloudflare Zero Trust
  team (free for up to 50 users).
- `tmux` and `cloudflared` on the computer that runs gridterm.
- A phone or browser with passkeys: iOS 16+, Android 9+, or a current Chrome,
  Edge, Firefox or Safari.

## 1. Install

```bash
sudo apt install tmux
```

Install `cloudflared` from Cloudflare's package repository; see
<https://pkg.cloudflare.com/>. Then, from a source checkout or an unpacked
release:

```bash
./install.sh --remote
```

This installs `gridterm-remote`, two systemd user services
(`gridterm-remote.service` and `gridterm-tunnel.service`, not started), an
example config in `~/.config/gridterm/remote.toml` and
`~/.config/gridterm/cloudflared.example.yml`.

Turn on tmux mode in `~/.config/gridterm/config.toml`, then restart gridterm:

```toml
[remote]
tmux = true
```

In tmux mode each gridterm tab runs inside its own tmux session on a private
tmux server (`tmux -L gridterm`). It looks and works like a normal tab. Your
programs keep running if gridterm closes or crashes, and gridterm reattaches
them when it opens again. Closing a tab still ends its programs. Selecting text
with the mouse copies it to the clipboard.

## 2. Cloudflare Access

In the Cloudflare dashboard, go to **Zero Trust → Access → Applications → Add
an application → Self-hosted**.

- **Application domain:** the host name you will open on your phone, for
  example `term.example.com`.
- **Session duration:** 24 hours or less.
- **Policy:** action *Allow*, include *Emails*, and list your own email
  address. Add a second factor at your identity provider if you can.
- Under **Settings → Cookies**, turn on *HTTP Only*. Leave *Same Site* at
  *Lax*: the app needs the Access cookie on its WebSocket.

Save it, open the application again and copy its **Application Audience (AUD)
Tag**. Your **team domain**, `<team>.cloudflareaccess.com`, is shown in Zero
Trust under **Settings**.

Fill in `~/.config/gridterm/remote.toml`:

```toml
listen = "127.0.0.1:7681"
public_url = "https://term.example.com"
allowed_emails = ["you@example.com"]

[access]
team_domain = "yourteam.cloudflareaccess.com"
aud = "the AUD tag"
```

Then check it:

```bash
gridterm-remote check
```

## 3. Cloudflare Tunnel

```bash
cloudflared tunnel login
```

```bash
cloudflared tunnel create gridterm
```

```bash
cloudflared tunnel route dns gridterm term.example.com
```

`create` prints the tunnel's ID and writes its credentials to
`~/.cloudflared/<ID>.json`. Copy the example and fill in the ID, the
credentials path and your host name:

```bash
cp ~/.config/gridterm/cloudflared.example.yml ~/.config/gridterm/cloudflared.yml
```

Set the Access application up (step 2) **before** you start the tunnel, so the
host name is never reachable without it.

## 4. Turn it on and add your phone

Click **Remote** in gridterm's header bar. It starts both services; click it
again to stop them. (Or use `systemctl --user start gridterm-remote
gridterm-tunnel`. To have it on after every login, `systemctl --user enable`
them.)

Adding a device needs a one-time code from the computer itself:

```bash
gridterm-remote enrol
```

It prints a code that works once, for 10 minutes, and only for the
Cloudflare account it was made for. With more than one email in
`allowed_emails`, say which: `gridterm-remote enrol you@example.com`. On your phone, open
`https://term.example.com`, sign in to Cloudflare, tap **Add this device**,
type the code and create the passkey. After that, the phone unlocks with
**Unlock with passkey**.

To add a laptop or another phone, run `gridterm-remote enrol` again.

## Using it

- **Pane list:** every tab of every gridterm window, with its folder, git
  branch and running command. Panes that need you come first. On a tablet or
  a wide window you get gridterm's own grid layout, with live panes.
- **View:** tap a pane to watch it. The text is scaled to fit the screen's
  width; pinch to zoom, double-tap to reset. Nothing you do can type into it.
- **Take control:** you can type, using the phone keyboard or the key bar
  (Esc, Tab, arrows, Ctrl and Alt that stay on for the next key, ^C, y/n,
  and more). The desktop sees what you type, live.
- **Typing bar** (control mode): write or dictate a whole line, then **Send**. It is pasted
  in one go and followed by Enter, so it suits prompts for coding agents.
- **Fit:** in control mode, resizes the terminal to your phone so long lines
  wrap. The desktop pane gets the same size while you type on the phone; when
  the desktop is used, it takes its size back until you type on the phone again.
- **Scroll back:** the ↑ button (or pull down at the top) shows the tab's
  history as text you can select and copy.
- **Full-screen programs** (some coding agents, `less`, `vim`) keep
  their own history, so scroll back only has their current screen. Take
  control, then drag up or down to scroll the program itself; the desktop
  scrolls with it.
- **Swipe** left or right to go to the next or previous tab.
- **Notifications:** the bell button turns phone notifications on or off for
  this device. They come when a pane needs you and nobody has it open, and
  stop when that device's passkey is removed. On an iPhone, first add the page to
  your Home Screen (Share → Add to Home Screen) and open it from there.
- **Lock:** the lock button signs the device out. The page also locks itself
  after 5 minutes in the background (the server enforces this too), and its
  terminals disconnect while it is in the background.

## Hiding a tab

Right-click a tab and choose **Hide / Show in Remote Access**. A hidden tab
is never listed, opened or sent to a browser, and an open view of it closes.
Its title bar says "hidden from remote". Use it for tabs with secrets on
screen.

A hidden tab is kept out of the app, but it is not a security boundary
against someone in control mode. **Control mode is a full shell running as
you**: that person can read any tab, any file, and change the audit log
file. Treat "take control" as giving SSH access. If you switch a remote
view to another tab with tmux keys, the view closes.

## Devices, sign-in and logs

```bash
gridterm-remote passkeys
```

```bash
gridterm-remote revoke 2
```

`passkeys` lists the devices that can sign in; `revoke N` removes one, and
ends its open sessions and terminals at once. To lock everyone out at once,
stop remote access with the **Remote** button. Removing an email from
`allowed_emails` (then restarting) or from the Access policy also closes
open terminals, within the Access token's lifetime.
For an extra layer you can also revoke the person's sessions in Cloudflare
(**Zero Trust → My Team → Users**).

Every sign-in, failed attempt, refused request, opened tab and stop is
logged, with the email and IP address, to
`~/.local/state/gridterm/remote-server/audit.log`, and a copy of each line
goes to the journal (`journalctl --user -u gridterm-remote | grep audit:`),
which a remote shell cannot rewrite. What you type is never logged. The desktop also gets a notification when someone starts viewing or
controlling a tab, and the pane shows a blue **REMOTE** badge.

The server's data (passkeys, push keys, audit log) is in
`~/.local/state/gridterm/remote-server/`, readable by you only.

## Settings

`~/.config/gridterm/remote.toml`, section `[security]`:

| Setting | Default | Meaning |
| --- | --- | --- |
| `session_hours` | 12 | A passkey sign-in lasts at most this long (at most 24). |
| `idle_minutes` | 30 | It ends sooner after this long without typing or tapping (at most 60). |
| `lock_minutes` | 5 | ...or after this long with the page in the background (2 to 60). |
| `push` | true | Allow phone notifications. |

Restart the service after a change (click **Remote** off and on).

## What it protects against, and what it doesn't

- Requests that did not come through your Access application, used an
  expired or forged token, or are for another email: refused.
- Another site trying to use your signed-in browser (CSRF, cross-site
  WebSockets): refused. Changes need a same-origin request with a token only
  the app's page can read.
- A stolen Cloudflare session cookie: not enough without a passkey device.
- A lost phone: it still needs its screen lock to use the passkey; revoke it
  with `gridterm-remote revoke`.
- Passkeys that sync (iCloud Keychain, Google Password Manager) are as safe
  as that account: anyone who gets into it gets the passkey. Protect it with
  its own strong sign-in. (In NIST SP 800-63B terms a synced passkey is AAL2,
  a device-bound one AAL3.)
- **Not covered:** someone who has your unlocked phone while it is signed in,
  or who controls your Cloudflare account. Anyone you let in can run any
  command as you. Only allow your own email addresses.

Notifications go through your browser's push service (Google, Apple, Mozilla
or Microsoft), encrypted end to end. They contain the pane's folder and
command name, never the screen.

## Troubleshooting

- **No Remote button:** gridterm is not in tmux mode (see step 1).
- **The Remote button is greyed out:** `./install.sh --remote` was not run.
- **403 "Not allowed":** check `aud`, `team_domain` and `allowed_emails`, then
  run `gridterm-remote check`. `journalctl --user -u gridterm-remote` shows
  the server's messages, and the audit log shows why requests were refused.
- **421 or "wrong host":** `public_url` must be exactly the address in the
  browser.
- **The list is empty:** only tabs opened in tmux mode are shown. Restart
  gridterm after turning tmux mode on.
- **No notifications on iPhone:** open the app from the Home Screen icon, not
  from Safari.
