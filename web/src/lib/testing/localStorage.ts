// A `localStorage` for tests that never mount a component.
//
// `bun test` has no storage of its own and happy-dom (registered by
// `svelte-client` for the tests that do mount one) does not expose it as a
// global in this version. The stores that keep a browser-side cache guard every
// read and write with `typeof localStorage === 'undefined'`, so a test that wants
// to see the cache move has to give them one.

export interface FakeStorage {
  data: Record<string, string>;
}

/** Installs a minimal `localStorage` on `globalThis` and returns it, so a test
 *  can seed it and read what a store wrote. */
export function installLocalStorage(seed: Record<string, string> = {}): FakeStorage {
  const storage: FakeStorage = { data: { ...seed } };
  const api = {
    getItem: (key: string) => (key in storage.data ? storage.data[key] : null),
    setItem: (key: string, value: string) => {
      storage.data[key] = String(value);
    },
    removeItem: (key: string) => {
      delete storage.data[key];
    },
    clear: () => {
      storage.data = {};
    },
    key: (index: number) => Object.keys(storage.data)[index] ?? null,
    get length() {
      return Object.keys(storage.data).length;
    },
  };
  Object.defineProperty(globalThis, 'localStorage', {
    value: api,
    configurable: true,
    writable: true,
  });
  return storage;
}
