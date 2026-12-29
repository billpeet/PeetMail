# Updates

PeetMail checks for a new version a minute after it starts and every six hours after that. When there is one, it downloads it in the background and checks that it really comes from PeetMail.

When it's ready, the bottom bar says **"… is ready · restart to update"**. Click it, or press **Ctrl+Shift+U**, and PeetMail closes, installs the update without asking anything, and opens again. On Linux the new version replaces your AppImage file where it is, so keep the file somewhere you can write to (your home folder is fine). Your mail and sign-ins stay as they are. It won't restart while you have a message open in the composer or one is still sending.

After an update, **What's new** shows what changed since you last looked. The whole list is in the command palette (**Ctrl+K** → What's new) and under **Settings → Updates**.

## Stable and Canary

Under **Settings → Updates** you choose which versions you get:

- **Stable**: releases that have been tried on Canary first.
- **Canary**: every change as soon as it's built, often several a day. You see new things first, and you may also see new problems first.

The version at the top of **Settings → Updates** shows what you’re running. Choosing a different channel checks it straight away. Click **Restart to switch** when the download is ready, or **Cancel switch** to keep your current channel.

Stable can be older than your Canary build. PeetMail checks whether it can safely open your mailbox data. If it can’t confirm that, your choice stays pending and PeetMail checks again automatically. You can keep using Canary while you wait.

## Downloads and restarts

Turn off **Download updates automatically** to get a notification before downloading. Automatic downloads also wait when Windows or Linux NetworkManager reports a metered connection, unless you enable them for those connections. **Check now** checks and downloads immediately, even on a metered connection. Use **Cancel** to stop the current check or download without changing channels. A completed download stays ready if you quit and reopen PeetMail.

After the update, PeetMail returns to your mailbox and reopens the selected conversation if it’s still there. Search text isn’t saved. If a download or installation fails, choose **Retry**. If the problem continues, download the installer for your current channel from the releases page.

## Installing on Windows

Open the downloaded setup file. On a new installation, PeetMail installs for your Windows account, creates shortcuts and opens automatically. To remove it, use Windows Settings → Apps → Installed apps.

## On Linux

Allow the downloaded AppImage to run as a program in its file properties, then open it. Choose **Install and reopen** to add PeetMail to the applications menu. It copies the app to `~/.local/opt/peetmail/PeetMail.AppImage` and moves any existing login shortcut to that copy. Once it reopens, you can delete the download. Open PeetMail from the applications menu to update the installed copy.

Pin PeetMail from the applications menu after installation. If an old pin shows a blank or generic icon, unpin it and pin the installed copy instead.

Choose **Keep portable** to run directly from the downloaded file. You can install later in **Settings → Updates**. Portable and installed copies share your mail and settings.

To uninstall, open the installed copy and choose **Settings → Updates → Remove**. Confirm **Remove and quit**. Your data and saved sign-ins stay on the computer. Sign out first if you want to disconnect your accounts.

PeetMail updates itself when you run it as the AppImage from the releases page. A copy built from source, or packaged by someone else, says **"PeetMail updates itself only when run as an AppImage"** under **Settings → Updates**; update that copy the way you installed it.
