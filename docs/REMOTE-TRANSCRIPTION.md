# Remote transcription

The `remote-transcription` feature branch adds manual transcription of voice
messages through an OpenAI-compatible provider (OpenAI, Grok, Gemini or a
local server). Pick the provider in **Settings → Transcription**; the API key
stays in the OS keyring. Right-click a voice message and choose
**Transcribe**: the audio is sent only to the endpoint you configure. The
transcript shows inside the voice message's bubble, under the player, in a
band tinted with the theme's link colour; while it is under way the band
says so, and a failure shows there with **Try again**.

**Auto-transcribe incoming voice messages**, in the same section, is off by
default and greyed out until a provider is chosen and an API key is saved.
While it is on, each audio message that arrives from someone else while
Parlo runs is transcribed without a click, two at a time per account, and
shows in its bubble as a manual transcription does. Every such audio is sent
to the provider, which may incur cost. History, older chats opened later, our
own voice messages and audio already transcribed are never sent. A failure
shows in the bubble with **Try again**; turning the setting off drops the
voice messages still waiting, and those already under way finish.

While that setting is off, a single chat (a contact or a group) can still be
chosen: its info panel has its own **Auto-transcribe incoming voice
messages** switch, also offered in the chat list's right-click menu. The same
rules apply, only to that chat. The choice is kept on this computer for that
account, survives clearing the chat and is forgotten when the chat is
deleted. While the setting in Settings is on, the chat's switch shows on and
cannot be turned, since every chat is covered; without a provider and an API
key it is greyed out, with a link to Settings. Letting a chat go drops its
voice messages still waiting.
