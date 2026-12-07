# Install the converter app (Wax Service Shell)

The converter app turns websites, ZIM files (like Kiwix's Wikipedia), EPUB
books, PDFs and folders of web pages into packs for a DeltOS box. This page
says how to put it on your computer and make your first pack.

**Where to download it:** the latest release on GitHub,
<https://github.com/TheDataStar/wax-format/releases/latest>. Scroll down to
**Assets** and pick the one file for your computer (below).

## Why your computer warns you

The app is not yet signed with an Apple or Microsoft developer certificate
(those cost money and need an account with each company). So the first time
you open it, your computer says it doesn't know who made it. That is
expected. The steps below show the one extra click to open it anyway. You
only do this once.

## Windows (10 or 11)

1. Under **Assets**, download the file ending in **`x64-setup.exe`**.
   (The `.msi` file works too, if you prefer it.)
2. Open it from your Downloads folder.
3. A blue box may say **"Windows protected your PC"**. Click **More info**,
   then **Run anyway**.
4. Follow the installer. It puts **Wax Service Shell** in your Start menu.

## Mac (Apple silicon or Intel)

1. Under **Assets**, download the file ending in **`universal.dmg`**.
2. Open it, and drag **Wax Service Shell** onto the **Applications** folder.
3. Open the app from Applications. The Mac says it **can't check the
   developer** (or that the app "can't be opened"). Click **Done** (or
   **OK**).
4. Open **System Settings**, then **Privacy & Security**. Scroll down: next
   to "Wax Service Shell was blocked", click **Open Anyway**, then enter your
   Mac's password.
5. From now on it opens like any other app.

## Linux

* **Ubuntu, Debian, Mint and similar:** download the file ending in
  **`amd64.deb`**, then in a terminal in your Downloads folder run
  `sudo apt install ./Wax*amd64.deb` (or double-click it to open
  your software centre). It appears in your applications as Wax Service
  Shell.
* **Any other Linux:** download the file ending in **`.AppImage`**, then run
  `chmod +x Wax*.AppImage` and open it. Nothing needs installing.

## Your first pack: a small Wikipedia

1. **Get a small Wikipedia file.** Go to
   <https://download.kiwix.org/zim/wikipedia/> and find a file whose name
   starts with **`wikipedia_en_100_mini_`** (Wikipedia's top 100 articles,
   text only, a few megabytes). Take the one with the newest date at the end
   of its name. Any other `.zim` file from there works the same way, but the
   big ones take hours.
2. **Open Wax Service Shell** and, under **Or convert a file**, choose
   **ZIM file**. Pick the file you downloaded.
3. The app **reads the file first** and tells you what it holds. Wikipedia's
   files don't say their licence, so the app asks: choose **CC BY-SA 4.0**
   (Wikipedia's licence) and put **Wikipedia contributors** as the credit if
   it asks for one.
4. Press **Build the pack**. You see it work through the articles, with the time
   left. A small file takes under a minute.
5. Press **Look through the pages** to read the pack the way a DeltOS box
   will show it. When you're happy, press **Mark as reviewed**.

## Your publisher key (do this once)

A DeltOS box only installs packs signed with a key it trusts, so nobody can
slip in a changed or fake pack.

1. In the app, open **Settings** (bottom left), then **Your publisher key**.
2. Choose a password of at least 10 characters that you will remember, type
   it twice, and press **Make my publisher key**. Nobody can recover this
   password for you.
3. Press **Save a copy of the key** and keep that copy on a USB stick
   somewhere safe.
4. Press **Copy the public key**. On each DeltOS box, open **Box settings**,
   then **Packs**, then **Trusted publisher**, paste it, and give the box's
   admin password. The public key is safe to share.

## Put the pack on a box

On the pack's page, under **Save for a box**, type your publisher key's
password and press **Save to a folder or drive**. Choose a USB stick, and
change the name if you like. Windows shows the saved file as a **DeltOS
pack**. Plug
the stick into the box: the pack shows under **Box settings → Packs → Add
packs**, ready to install.

## Videos

The app keeps videos exactly as they are. Making them smaller needs a free
program called `ffmpeg` on your computer; the app does not include it. If
you don't have it, that option is simply not offered.
