# The preview on a phone

**A design that was agreed on; it isn't built yet.** When it is, what lasts of it moves to Studio's README, and this page goes.

The preview shows the entry being edited in ODIX Studio, live in a phone's browser. The `.odix` format, the project format, the readers and the apps don't change.

Publishing, the other half of this design, is built; its rules are in [project-format.md](project-format.md#to-a-folder-for-readers).

## What the author sees

**Phone…** above the preview opens a dialog with a QR code and the address. The phone's camera opens it in the browser. From then on the phone shows what Studio's preview shows, also while typing, and keeps its place on the page. It follows the project tab that is in front.

- **A tap on a link** shows that entry on the phone. Studio's editor stays where it is. The next change in Studio brings the phone back to the entry being edited.
- **The dialog can be closed.** A mark in the toolbar shows that the preview is on, and how many phones are connected. It ends with **Stop**, or with Studio.
- **Nothing is on by itself.** Studio opens no port until the author asks.

## Two ways to connect

| | Wi-Fi | USB cable |
|---|---|---|
| Needs | Phone and computer in the same network | Android with USB debugging, and `adb` |
| Studio listens on | The network | This computer only (`127.0.0.1`) |
| Windows Firewall | Asks the first time; the author has to allow it | Not involved |
| Address | In the QR code | Studio shows the `adb reverse` command to copy |

- **Which address:** a computer often has several, from virtual machines for example. Studio takes the one of the network with a way out, and offers the others in a list.
- **When nothing arrives:** Studio can't see why. As long as no phone has connected, the dialog names the usual reasons: the firewall, another network, and guest networks that keep devices apart.

## What it shows, and what it doesn't

The page comes from the same code as Studio's preview, in the phone's own browser at the phone's size. **It isn't DictTango.** DictTango puts the entries into its own page, with its own styles, scripts, fonts and the user's settings.

To come closer, the phone page gets the few rules of DictTango's standard page that change a dictionary's look: the page width for phones, table lines and spacing, the colour of `<mark>` and the largest image width. A switch shows its standard dark mode. They go into `head_base` and `head_user`, the [slots](page-assembly.md#slots-in-page-order) meant for this.

**For the exact look,** build and open the files in DictTango on the phone. Its PC console can already upload them.

A live preview inside DictTango would be exact and quick. It needs work in the app, so it is a task of its own with its own design. Nothing here stands in its way.

## Security

A dictionary's HTML and scripts are other people's code, and the network is other people's too. So there are two parties to keep out.

**Others in the network**
- Every address contains a random key of 128 bits, made anew each time the preview is started. Without it every request gets the same "not found".
- The server only answers `GET`, and only when it was addressed by IP address or as `localhost`. It can't change anything.
- **Limit:** the connection isn't encrypted, because a browser would warn about a certificate made at home. Someone who can listen in on the Wi-Fi can read the entries that are shown. The dialog says so, and names the cable as the other way.

**The dictionary's own scripts**
- As in Studio, the page is in a sandboxed frame with the same policy: no network, no files, nothing outside its own media.
- The frame around it, Studio's own page, has another key. It alone hears of new pages and asks for entries.
- **One gap a browser leaves:** a script can still send data out through WebRTC. Studio's window removes that from every frame, but no page can do so in a browser. This is why the page is told so little. It can read its media and the few pages just shown, and can't ask for another entry.
- **A link is followed only after a real tap.** Otherwise a script could walk through the whole dictionary, one link after another.

This arrangement was tried out on a computer, in Edge, with Studio's hostile test dictionary and a few more attacks. Of the 37 (some of them only make sense in Studio's window) none reached the outer frame, its address or a file. Fonts, sounds, pictures and scripts worked. Only WebRTC sent something out. The browser also told a real click from one made by a script.

**Not tested yet:** a real phone, the firewall's question, and Wi-Fi. That is the first step of building it.

## How it is done

- A small HTTP server in Studio's Rust part, which runs only while the preview is on. Media are answered as for the preview today, plus parts of a file, which some browsers want for sound and video.
- Studio's page on the phone hears of a new page over one open connection. A slow phone skips the pages in between.
- The page is assembled again for the phone, because its links lead to another address, and only when a phone asks.
- New libraries: one that parses HTTP requests and one that makes QR codes, both small.

## Steps

1. **First on a real phone:** the server and the bare page, over Wi-Fi and cable. What doesn't work changes this design before the rest is built.
2. **The rest:** links, dark mode, the dialog. The hostile dictionary joins the window test, against this server.

## Decided

The phone page copies DictTango's basic styles. The copy has to be updated when the app's page changes; without it, tables would look different on the phone.

## Left out

- Looking words up on the phone, and editing there.
- Installing `adb`, or starting it.
- The live preview inside DictTango.
