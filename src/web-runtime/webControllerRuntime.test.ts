export {};
const testModule: string = "node:test";
const assertModule: string = "node:assert/strict";
const { test } = (await import(testModule)) as {
  test(name: string, fn: () => Promise<void> | void): Promise<void>;
};
const assert = (await import(assertModule)).default as {
  equal(actual: unknown, expected: unknown, message?: string): void;
  deepEqual(actual: unknown, expected: unknown, message?: string): void;
  ok(value: unknown, message?: string): void;
};

// Install minimal browser globals BEFORE loading webControllerRuntime.ts
type StorageMap = Map<string, string>;
function createMemoryStorage(): Storage {
  const store: StorageMap = new Map();
  return {
    get length() {
      return store.size;
    },
    clear() {
      store.clear();
    },
    getItem(key: string) {
      return store.get(key) ?? null;
    },
    key(index: number) {
      return Array.from(store.keys())[index] ?? null;
    },
    removeItem(key: string) {
      store.delete(key);
    },
    setItem(key: string, value: string) {
      store.set(key, String(value));
    },
  };
}

class MockWebSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  static instances: MockWebSocket[] = [];

  readonly url: string;
  readyState = MockWebSocket.CONNECTING;
  sent: string[] = [];
  onopen: ((ev: Event) => void) | null = null;
  onmessage: ((ev: MessageEvent) => void) | null = null;
  onerror: ((ev: Event) => void) | null = null;
  onclose: ((ev: CloseEvent) => void) | null = null;
  closed = false;

  constructor(url: string) {
    this.url = url;
    MockWebSocket.instances.push(this);
  }

  send(data: string): void {
    this.sent.push(String(data));
  }

  close(): void {
    this.closed = true;
    this.readyState = MockWebSocket.CLOSED;
  }

  emitOpen(): void {
    this.readyState = MockWebSocket.OPEN;
    this.onopen?.(new Event("open"));
  }

  emitJson(obj: unknown): void {
    this.onmessage?.(new MessageEvent("message", { data: JSON.stringify(obj) }));
  }
}

const localStorageMock = createMemoryStorage();
const sessionStorageMock = createMemoryStorage();
const eventTarget = new EventTarget();

Object.defineProperty(globalThis, "localStorage", { value: localStorageMock, configurable: true });
Object.defineProperty(globalThis, "sessionStorage", { value: sessionStorageMock, configurable: true });
Object.defineProperty(globalThis, "WebSocket", { value: MockWebSocket, configurable: true });
Object.defineProperty(globalThis, "window", {
  value: {
    localStorage: localStorageMock,
    sessionStorage: sessionStorageMock,
    location: { protocol: "https:", origin: "https://web-remote.kukuvm.com", href: "https://web-remote.kukuvm.com/" },
    addEventListener: eventTarget.addEventListener.bind(eventTarget),
    removeEventListener: eventTarget.removeEventListener.bind(eventTarget),
    dispatchEvent: eventTarget.dispatchEvent.bind(eventTarget),
  },
  configurable: true,
});

const { webInvoke, listenWebHostEvent } = await import("./webControllerRuntime.ts");

function seedWebAuth(): void {
  localStorageMock.clear();
  sessionStorageMock.clear();
  localStorageMock.setItem(
    "kuku.web.v1.device_identity",
    JSON.stringify({
      device_id: "web-test-dev-1",
      device_name: "KuKu Web Test",
      controller_seed_32: Array.from({ length: 32 }, (_, i) => i + 1),
    })
  );
  localStorageMock.setItem(
    "kuku.web.v1.auth_session",
    JSON.stringify({
      cloud_base_url: "https://control-remote.kukuvm.com",
      access_token: "ku_test_revoked_token",
      refresh_token: "kur_test_revoked_refresh",
      user_id: "user-1",
      email: "tester@example.com",
      display_name: "Tester",
      trust_mode: "trusted",
      temp_idle_timeout_mins: 30,
      policy: {
        plan_id: "pioneer_free",
        max_lan_fps: 60,
        max_wan_fps: 60,
        relay_rate_limit_kbps: 0,
        max_concurrent_streams: 2,
        max_bound_nodes: 10,
        max_apk_upload_mb: 512,
        allow_self_hosted_relay: true,
      },
      lease: null,
      saved_at_ms: Date.now(),
    })
  );
}

test("401 on list_cloud_mesh_nodes clears persisted Web auth and emits signout", async () => {
  seedWebAuth();
  MockWebSocket.instances = [];
  const signOutEvents: Array<{ by?: string }> = [];
  const unlisten = await listenWebHostEvent<{ by?: string }>("account-remotely-signed-out", (ev) => {
    signOutEvents.push(ev.payload);
  });

  const origFetch = globalThis.fetch;
  globalThis.fetch = (async () =>
    new Response(JSON.stringify({ error: "invalid or expired user token" }), {
      status: 401,
      headers: { "Content-Type": "application/json" },
    })) as typeof fetch;

  try {
    const nodes = await webInvoke<unknown[]>("list_cloud_mesh_nodes");
    assert.deepEqual(nodes, []);
    const sess = await webInvoke<{ signed_in: boolean }>("get_account_session");
    assert.equal(sess.signed_in, false);
    assert.equal(localStorageMock.getItem("kuku.web.v1.auth_session"), null);
    assert.equal(signOutEvents.length, 1);
    assert.equal(signOutEvents[0]?.by, "unauthorized");
  } finally {
    unlisten();
    globalThis.fetch = origFetch;
    await webInvoke("sign_out_account");
  }
});

test("refresh_cloud_policy passes device_id and signs out on 401/403", async () => {
  seedWebAuth();
  MockWebSocket.instances = [];
  const requestedUrls: string[] = [];

  const origFetch = globalThis.fetch;
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    requestedUrls.push(String(input));
    return new Response(JSON.stringify({ error: "device not registered" }), {
      status: 403,
      headers: { "Content-Type": "application/json" },
    });
  }) as typeof fetch;

  try {
    const sess = await webInvoke<{ signed_in: boolean }>("refresh_cloud_policy");
    assert.equal(sess.signed_in, false);
    assert.ok(
      requestedUrls.some((u) => u.includes("/v1/mesh/policy?device_id=web-test-dev-1")),
      `expected ?device_id=web-test-dev-1 in ${JSON.stringify(requestedUrls)}`
    );
    assert.equal(localStorageMock.getItem("kuku.web.v1.auth_session"), null);
  } finally {
    globalThis.fetch = origFetch;
    await webInvoke("sign_out_account");
  }
});

test("refresh_cloud_session signs out immediately on 401", async () => {
  seedWebAuth();
  MockWebSocket.instances = [];

  const origFetch = globalThis.fetch;
  globalThis.fetch = (async () =>
    new Response(JSON.stringify({ error: "device not registered or revoked" }), {
      status: 401,
      headers: { "Content-Type": "application/json" },
    })) as typeof fetch;

  try {
    const sess = await webInvoke<{ signed_in: boolean }>("refresh_cloud_session");
    assert.equal(sess.signed_in, false);
    assert.equal(localStorageMock.getItem("kuku.web.v1.auth_session"), null);
  } finally {
    globalThis.fetch = origFetch;
    await webInvoke("sign_out_account");
  }
});

test("/v1/signal unauthorized error and remote_account_sign_out clear session and tear down WS", async () => {
  seedWebAuth();
  MockWebSocket.instances = [];
  const signOutEvents: Array<{ by?: string }> = [];
  const unlisten = await listenWebHostEvent<{ by?: string }>("account-remotely-signed-out", (ev) => {
    signOutEvents.push(ev.payload);
  });

  try {
    await webInvoke("get_account_session");
    assert.equal(MockWebSocket.instances.length, 1);
    const ws1 = MockWebSocket.instances[0]!;
    ws1.emitOpen();
    assert.ok(ws1.sent[0]?.includes("authenticate_session"));

    ws1.emitJson({
      type: "error",
      payload: { code: "unauthorized", message: "invalid access_token" },
    });
    assert.equal(ws1.closed, true);
    assert.equal((await webInvoke<{ signed_in: boolean }>("get_account_session")).signed_in, false);
    assert.equal(signOutEvents.length, 1);
    assert.equal(signOutEvents[0]?.by, "unauthorized");

    // Also verify remote_account_sign_out for matching device_id
    seedWebAuth();
    await webInvoke("get_account_session");
    assert.equal(MockWebSocket.instances.length, 2);
    const ws2 = MockWebSocket.instances[1]!;
    ws2.emitOpen();
    ws2.emitJson({
      type: "remote_account_sign_out",
      payload: { target_device_id: "web-test-dev-1", reason: "signed_out_remotely" },
    });
    assert.equal(ws2.closed, true);
    assert.equal((await webInvoke<{ signed_in: boolean }>("get_account_session")).signed_in, false);
    assert.equal(signOutEvents.length, 2);
    assert.equal(signOutEvents[1]?.by, "signed_out_remotely");
  } finally {
    unlisten();
    await webInvoke("sign_out_account");
  }
});
