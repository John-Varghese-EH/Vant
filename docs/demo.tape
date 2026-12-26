Output docs/vant-demo.gif

Set Shell "bash"
Set FontSize 15
Set Width 1120
Set Height 640
Set Padding 20
Set Theme "Catppuccin Mocha"
Set TypingSpeed 40ms

Type "# 1. Start the headless Vant host daemon (iroh QUIC P2P)"
Enter
Type "vantd --relay default --lan-discovery true &"
Enter
Sleep 2s

Type "# 2. Issue a scoped, rotatable invite ticket"
Enter
Type "vant invite --models qwen3.8-27b --ttl 4h --max-concurrent 2"
Enter
Sleep 2s

Type "# 3. Connect from a client laptop over direct P2P QUIC"
Enter
Type "vant connect vant://<invite-ticket>"
Enter
Sleep 2s

Type "# 4. Preview coding-agent config without touching dotfiles"
Enter
Type "vant env claude --dry-run"
Enter
Sleep 4s
