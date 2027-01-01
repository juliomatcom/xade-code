# Remote Relay

Remote Relay lets you watch and drive your Xade Code sessions from a phone or any browser, on your local network (Wi-Fi or Ethernet) or over mobile data (5G/4G). There is no account. Sessions travel straight between your phone and your computer over a direct encrypted peer-to-peer WebRTC link; only the encrypted connection setup passes through a relay.

## Pair a phone

1. Use any network on the phone: the same Wi-Fi as the computer, or mobile data (5G/4G).
2. In Xade Code, click the phone icon in the top bar (or open the app menu and choose **Remote Relay**), then click **Start sharing**.
3. Scan the QR code with the phone's camera and open the link. By default, the page sends the encrypted connection answer to Xade Code automatically through the pairing worker; if that fails or the worker is disabled, tap **Trouble connecting?** and copy or share the answer into Xade Code Desktop.
4. The phone shows a 4-digit code. Xade Code shows one too.
5. Click **Allow** in Xade Code only if both show the same digits. If the phone shows a different code, or none, click **Reject**.

If automatic handoff is unavailable, copy the answer shown on the phone and paste it into Xade Code's **Or paste the answer** field, then click **Pair**.

The QR code expires after one minute; **New code** makes another. A pasted answer is still accepted for three minutes, enough to copy it over from a phone on mobile data. Pairing admits one phone at a time.

## What the phone can do

- List your open and recent sessions, Multi-Sessions included, and read their transcripts as they stream. A chat opens on its latest messages; scroll up to load earlier ones.
- Start a new chat with the pencil at the top: pick one of your open workspaces, then tap a solo session on your last model and thinking level, or the team you last used there. Your other teams, CLIs, models and thinking levels are below.
- Close a chat with **Close session** in the menu at the top right: it closes on the desktop too, window included, and stays in Recent.
- Send a prompt, steer a running turn, and stop it. In a Multi-Session, type `@` to pick the member to send it to.
- Attach files from the phone (up to 50 MB each) with the paperclip. They are saved in Xade Code's temporary attachments folder and added to the message as `#path`, like an attachment on the desktop.
- Approve or deny a permission request, or approve and turn Auto on. The desktop shows Auto on when the phone did.
- Resume a Multi-Session's paused broadcasts.
- See each finished turn's result card (checks, changed files and its picture) and tap a picture, attachment or Before/After result to view it full screen.

The page is updated with each Xade Code release. When the page and your desktop run different versions, the page says which one to update; everything the older side supports keeps working.

The phone never sees your settings, credentials or quota. Typed text and screenshots from Computer Use are not sent: the phone sees the same cleaned records the transcript stores.

## Voice input (protocol 4)

The phone can dictate a prompt. Transcription is local only: audio goes from the phone to the desktop over the encrypted link, is transcribed by the desktop's `whisper-cli`, and is never saved. The transcript returns to the phone only; it is never inserted into a desktop composer.

- Host `hello.voice_ready` reports whether desktop voice input is ready; a change is sent as a fresh `hello` (with sessions and launchers). The phone shows the mic only when protocol 4 is negotiated and voice is ready.
- Client `transcribe` {job_id, index, total, data}: ordered base64 WAV pieces (16 kHz mono, 10 MB cap, held in memory). Client `cancel_transcribe` stops a job. A pause, a lost link or a disconnect also cancels the connection's jobs.
- Host `transcribed` {job_id, text} on success; `transcribe_failed` {job_id, error} with one of `not_ready`, `busy`, `nothing_heard`, `invalid_audio`, `too_large`, `bad_pieces`, `failed`.

## Result cards and pictures (protocol 6)

- Snapshots, older pages and live updates carry each finished turn's result card: its check rows and when Xade saw them, the changed files relative to the session folder (at most 50, the rest counted), added and removed totals, and a picture id when the desktop shows one. A Before/After card carries `picture` (After) and `picture_before`; the phone shows After first with a switch. Passes older than the desktop start or the workspace's last edit are shown as out of date.
- The phone receives pictures only as opaque ids: Markdown images and `svg` fences become `xade-image:<id>`, user attachments arrive as `images` ids, and cards use the picture ids above. The phone never receives a path or URL in a picture request and never fetches a remote URL in the page. `load_image {image_id, full}` asks the desktop for the preview or full-size picture; the desktop answers `image` (base64 JPEG, or PNG when transparent, with its pixel size) or `image_failed`.
- The desktop serves a file only inside the session folder or temp (`may_read`, re-checked after resolving links), rasterizes SVG on the media background, fetches remote image URLs through its usual image fetcher and limits, and uses an already-cached live-page snapshot only. Previews are at most 900 px on the long side and 1 MiB; full views at most 2400 px and 2 MiB, shrinking to fit. The id map is bounded and cleared with the subscription. Tool-result images and Computer Use screenshots never reach the phone.
- The page requests pictures within one screen of the view, at most two at a time, keeps the newest 40 blob URLs and revokes older ones. Tap opens the full picture; tap, Escape or Back closes it. Older desktops and pages keep working: `xade-image:` links show their alt text, and the page sends no `load_image` before protocol 6.

## Privacy

- **Sessions never touch a server:** Once connected, all chat traffic goes straight between your phone and your computer over an encrypted peer-to-peer WebRTC link. Chats, prompts and all session data never go through the relay or any server; the relay carries only the encrypted connection setup (see below).
- **Connection setup (STUN & pairing worker):** To find their public addresses, Xade Code and the phone page send STUN requests to `stun.cloudflare.com:3478` (Cloudflare sees both public IP addresses): the phone each time it connects, the computer every 20 seconds while sharing is on, so it always knows its current address. Unless disabled in `settings.json`, an encrypted connection handoff (under 1 KiB, expires after 120 seconds, encrypted with a key derived from your session token) also passes through a Cloudflare Worker (`relay.xadecode.workers.dev`) so pairing and reconnecting over mobile data work automatically without copying answers or forwarding router ports. Cloudflare sees IP addresses and request timing, never the decrypted handoff, prompts, files, or session data.
- **Self-host or disable the worker:** Set `"remote": {"worker_url": "https://your-worker.workers.dev"}` in `settings.json` to use your own Cloudflare Worker (the `worker/` folder in this repository), or set `"remote": {"worker_url": ""}` to disable it completely and rely only on pasted answers / router port forwarding.
- **Pictures:** the phone receives a resized copy only over the encrypted link when it asks for an image id, and picture requests carry only opaque ids, never a file path or URL. A remote image URL in a message is fetched by your computer, with the same size and timeout limits as the desktop chat, not by the phone. Computer Use screenshots and tool-result images are never sent.
- The link is encrypted, and the 4-digit code ties it to the QR code you scanned. Until you click Allow, Xade Code ignores everything the phone sends and sends it nothing.
- The QR code includes your computer's public address as well as its local one, plus a one-time token. It expires with the code, but do not share a picture of it.
- While sharing is active the computer stays awake. Clicking **Disconnect** on either device ends the session, invalidates the reconnect token and unpairs the phone; closing Xade Code keeps the pairing stored privately on this computer, so reopening Xade Code resumes listening for your paired phone automatically.

## Away from your network

Pairing and reconnecting work on the same local network (Wi-Fi or Ethernet) or over mobile data (5G/4G), including after switching networks or closing the browser tab. With the default pairing worker enabled, the desktop learns your phone's new address automatically and dials out through your home router, and it sends the phone its own current public address, so the one in the QR code may change too. Xade Code's relay hands your phone's connection details to your computer, so pairing and reconnecting over mobile data need no copying and, usually, no port forward. If you disable `worker_url` in `settings.json`, direct mobile reconnects after a closed tab require UPnP or one UDP port-forward rule on your home router.

### Reconnecting over mobile data

With the relay on (the default), a phone that changed network (or a reopened tab) sends its new address through the relay; your computer answers with its own current address and dials it back, so the router steps below are only needed when the relay is turned off or your carrier blocks direct connections.

Many home routers only let in traffic from an address your computer has already sent to. While the phone is in the background, Xade Code keeps its connection open and keeps calling it until the phone comes back or you click **Disconnect**; the page resumes that same connection, so it keeps its port. If the browser tab was closed, the phone comes back on a new port and the reconnect may be dropped. Two settings in `settings.json` fix that by opening the Remote Relay's port:

- `"remote": {"port_mapping": true}` (the default) asks your router to open the port automatically through UPnP or NAT-PMP. It works when UPnP is turned on in your router; the port closes again when sharing stops.
- `"remote": {"udp_port": …}` is the UDP port Xade Code uses. The first time a phone connects, the free port it picked is saved here, so it stays the same from then on. Add one port-forward rule on your router for that port (UDP, same port, to your computer) and reconnecting works even with UPnP off. Change the number to use another port; set `0` to pick a new free one at the next connection.
- `"remote": {"worker_url": "…"}` is the relay Xade Code uses (default `https://relay.xadecode.workers.dev`); set your own deployment's URL (source in `worker/`), or `""` to turn it off.

#### Forward the port on your router (once)

Do this if the Remote Relay dialog says **not forwarded by the router** and you want a closed or reopened phone tab to reconnect over mobile data. It is not needed on Wi-Fi, or when the phone only went to the background.

The phone sends from whatever address and port its carrier gives it, and that can change. Your router accepts anything that arrives on the forwarded port and passes it to your computer, so only the computer's port needs a rule, never the phone's.

```text
Phone on 5G
198.51.100.24:any port      (changes, never forwarded)
        ↓
Your router 203.0.113.7:65063
        ↓  rule: UDP 65063 to this computer
Your computer 192.168.2.12:65063 (Xade Code)
```

1. Connect your phone once, so the port is saved. Open the Remote Relay dialog and read the **This computer** line, for example `192.168.2.12:65063`: the first part is your computer's local IP, the number after `:` is the port.
2. Give your computer a fixed local IP: in your router's settings, add a DHCP reservation (sometimes called *static lease* or *address reservation*) for this computer. Otherwise the router may hand it a different IP later and the rule stops working.
3. Add a port-forward rule (sometimes under *NAT*, *Virtual server* or *Port forwarding*):
   - Protocol: **UDP**
   - External port: the port from step 1 (e.g. `65063`)
   - Internal IP: the local IP from step 1 (e.g. `192.168.2.12`)
   - Internal port: the same port (e.g. `65063`)
4. Save, then start sharing again. The dialog's public address line shows your public IP and port; a phone on mobile data can now reach it even after its tab was closed.

If your router offers **UPnP**, turning it on does the same without a manual rule. If the computer's firewall asks, allow Xade Code to receive incoming connections. Some mobile carriers or office networks still block direct connections; there, reconnect over Wi-Fi.

## Platform notes

- **macOS** asks once to let Xade Code find devices on your local network. Allow it, or the phone cannot reach the computer.
- A firewall that blocks incoming UDP, or Wi-Fi with client isolation (some guest and office networks), stops the link. Xade Code says it could not reach the phone after two minutes.
- **Mobile backgrounding:** Short app switches keep the connection alive. If iOS or Android suspends or kills the browser tab in the background, reopen `xadecode.com/remote` — the page automatically retries reconnecting (with backoff, pausing while hidden and retrying right away when you return or your network comes back) without scanning a new QR code or clicking Allow again. This works on Wi-Fi and over mobile data unless your home router or mobile carrier blocks direct peer-to-peer dial-back, in which case tap **Try again**, tap **Stop**, or scan again.
