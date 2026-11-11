# TealTeam: set up this Chromebook

1. USB-C Ethernet adapter into the Chromebook, flat cable into the switch.
2. Wi-Fi OFF: bottom right, click Wi-Fi, switch it off.
3. Open **http://tealteam.local/**
   If it will not open: **http://tealteam/**, then **http://10.101.0.1/**
4. Trust the server once: open **http://tealteam.local/ca.crt** (it downloads). Go to `chrome://certificate-manager`, Local certificates, Import, pick **tealteam-ca.crt**, tick *Trust this certificate for identifying websites*. Sign out of the Chromebook and back in. Then open **https://tealteam.local/**: no warning, a padlock.
   (Details: docs/guides/EVENT_SETUP.md. Skip it and `http://` still works for scouting; the padlock is what lets this Chromebook keep pages to read when the server is out of reach.)
   Bookmark the **https** address (Ctrl+D). Pin it: three dots, Cast, save and share, Create shortcut, tick Open as window.
5. Sign in with the name and temporary password on your sign-in line. Then change the password on the Account page.
6. Clear old event data: type `chrome://settings/content/all` in the address bar, search `tealteam`, delete.
7. Keep the screen on: Settings, Device, Power, *While charging*: Keep display on. Stay plugged in.
8. Press **Save** once per robot. If the page says **Held on this device, not saved**, the server did not answer: the form is kept on this Chromebook and sends itself when the server is back. Do not clear the browser's data, and tell the lead scout. If the next form will not open, use a paper sheet until the server is back.
   If a form says **Not saved**, press **Open it to fix**, fix what it says, and save again.

Stuck? Find the lead scout. Do not use Wi-Fi, a hotspot, or a phone.
