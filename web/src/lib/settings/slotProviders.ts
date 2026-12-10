// Which providers get a «llama-server slots» panel in Settings → Providers.
//
// Slot positions (`id_slot`, `--slot-save-path`) are stock llama-server, so the
// panel is about the llama-server that belongs to this house: one this machine
// runs or one on the local network. The screen used to key on the provider's
// engine alone, so it showed up for every configured provider — a cloud
// llama.cpp included, where the slots are somebody else's business (08-12).

import type { BackendProvider } from '$lib/types';
import { uniqueBy } from '$lib/unique';

/** The part of a provider this question reads. */
export type SlotProvider = Pick<
  BackendProvider,
  'id' | 'provider' | 'source' | 'agentSlots' | 'auxSlot'
>;

/**
 * One panel per provider that can have the slots: it lives on this machine or
 * on the local network, and either it IS a llama.cpp or it already carries slot
 * numbers (someone wrote them, so they have to be readable and fixable).
 *
 * A provider whose source the server does not say is left out: guessing «local»
 * from a `localhost` address is the kind of guess that put the panel in front of
 * everyone in the first place.
 */
export function slotProviderPanels<T extends SlotProvider>(providers: readonly T[]): T[] {
  const eligible = providers.filter((provider) => {
    const atHome = provider.source === 'local' || provider.source === 'lan';
    if (!atHome) return false;
    return (
      provider.provider === 'llamacpp' ||
      (provider.agentSlots?.length ?? 0) > 0 ||
      provider.auxSlot !== undefined
    );
  });
  // The provider id is what the server stores the slots under, so a repeated id
  // is one provider — the first one wins, as the section's own rows expect.
  return uniqueBy(eligible, (provider) => provider.id);
}
