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

/** What the declared window does against the slots llama-server reports.
 *
 *  `slots_n_ctx` is how much context each slot has; the window declared for the
 *  model is what a turn asks for. A declared window bigger than the biggest
 *  slot is a turn waiting to fail: llama-server answers «request … exceeds the
 *  available context size». The screen says so instead of leaving the person to
 *  compare the two numbers by eye (decision 2026-12-11, 18.2).
 *
 *  Nothing to say when either number is missing: a guess here would warn about
 *  a slot nobody declared. */
export function declaredWindowFit(
  declared: number | null | undefined,
  slotsNctx: readonly number[] | null | undefined,
): { fits: true } | { fits: false; biggest: number } {
  if (!declared || declared <= 0) return { fits: true };
  const sizes = (slotsNctx ?? []).filter((size) => size > 0);
  if (sizes.length === 0) return { fits: true };
  const biggest = Math.max(...sizes);
  return declared > biggest ? { fits: false, biggest } : { fits: true };
}
