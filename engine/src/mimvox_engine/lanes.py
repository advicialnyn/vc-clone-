"""Where a block of speech is made: on this computer's models or on a receiver's."""

from __future__ import annotations

from .backends import SynthParams, TtsBackend


class Lanes:
    def width(self, backend: TtsBackend, lang: str) -> int:
        """How many blocks to ask for at once; 1 without a usable receiver."""
        return 1

    async def synthesize(self, backend: TtsBackend, text: str, lang: str, reference: str, params: SynthParams) -> str:
        """As ``TtsBackend.synthesize``. Cancelling the caller's task cancels the block on every lane."""
        return await backend.synthesize(text, lang, reference, params)


LANES = Lanes()
