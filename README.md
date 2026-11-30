# Violet App Store

The store lists public GitHub repositories tagged `violetos`. To publish a single-file Python app, put its UTF-8 entry point in `main.py` at the repository root, or in a single `python/NAME/main.py` directory. Put an optional `app.txt` (Home title) and `manifest.txt` (Violet permissions) alongside it. The script and its manifest must fit in 256 KiB. The phone supplies Python and the Violet library. Additional modules, assets and pip packages are outside this format.

Select the repository and tap **Get**. The store downloads those files from the revision it inspected and asks VioletOS to install the app on Home. The store declares `caps: install-apps`. On first use, VioletOS asks whether it may install apps and remembers the answer across restarts. If the phone needs Python, **Get** still adds the app to Home. The Agent requests the interpreter when it connects to the paired Mac, including after a reboot. **Retry setup** uses the existing install receipt. This requires a VioletOS build with the `install-app` operation and a companion that supports `ensure_python`.

Getting the same version again is safe. To replace a different installed version, remove it in Settings first. Removing an app also removes its saved data.
