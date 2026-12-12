# Store screenshots

Before an app-store submission, the release owner captures three screenshots of the Linux app and saves them in `packaging/screenshots/`.

Use a clean temporary `GROK_CHAT_DATA_DIR` and test accounts. Keep private prompts, session titles, API keys, usernames and the desktop background out of every image. Use the default Linux window decorations. Leave the screenshots uncropped and free of annotations, frames or promotional text.

| Filename | What to capture |
| --- | --- |
| `consilium-main.png` | The unmaximised main window, at most 1000 × 700 pixels, with a sample conversation using synthetic text |
| `consilium-routing.png` | The routing explanation with synthetic provider state |
| `consilium-recovery.png` | The backup and recovery view with synthetic sessions |

Once the release tag is public, host each image at an immutable HTTPS URL tied to a tag or commit. Add the URLs and one-sentence captions to the AppStream `<screenshots>` block. From the repository root, run the listing check.

```sh
packaging/check-distribution.sh --flathub-ready
```

See the [distribution plan](../../docs/DISTRIBUTION.md) for the rest of the submission requirements.
