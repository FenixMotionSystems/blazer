// A $state box a test can hand a component as its props object. A plain
// object would not re-render the mounted component when the test mutates a
// field; this proxy does — which is how a test drives a prop change (a research
// card flipping from running to done, say) without remounting.

export function reactiveProps<T extends Record<string, unknown>>(initial: T): T {
  const box = $state(initial) as T;
  return box;
}
