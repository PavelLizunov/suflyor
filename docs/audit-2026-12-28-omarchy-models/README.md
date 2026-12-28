# Model discovery and source selection

Baseline ff95d6b14dfa057aee87c8f43596c4c90224c32b. D-225 reproduces on
the released Omarchy plugin, the Windows and Wayland catalogue shares
the same row builder. macOS renders a separate server list and counts
files from the same inventory.

Use matching before and after images in English and Russian, default
theme, same display and scale, AI providers tab initially at the top.
Use a temporary profile, synthetic speech files and a local test server
advertising three different names. Cover empty, one real candidate,
many with long names, no match, active, refresh, pending download, Cancel,
manual connection and return. Keep paths, test addresses, screenshots of
personal data and any real service credentials out of git.

Verify the real Omarchy plugin in the existing shell and the host using
Slint MCP. Check local files, server advertisements and downloads in
isolation. Verify that browsing leaves the text and screenshot routes
untouched and a failed request remains retryable. Restore the worker after
the run. Windows uses the same fixture and the targeted gate. The macOS
check covers shared discovery and the separate server picker.

### Reproduction

On the 1920 by 1080 Wayland worker at scale 1 the 960 by 680 plugin
opened the saved connection editor before the current model. In the
installed-only view all three IDs from the synthetic server, two voice
assets, the diarizer and the question detector appeared alongside one
chat GGUF. The 720 by 600 Slint MCP run also reproduced the mixed list.
Empty, small and long libraries ran in English and Russian. All six MCP
runs exercised a no-match search. The raw captures stay off-repository.
