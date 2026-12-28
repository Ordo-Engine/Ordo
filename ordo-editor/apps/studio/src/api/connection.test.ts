import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { connection, send, UnreachableError } from './connection';

vi.mock('@/i18n', () => ({ i18n: { global: { t: (key: string) => key } } }));

const json = (status: number, body: unknown = {}) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

/** Never answers, but can be given up. */
const silent = (_url: string, init?: RequestInit) =>
  new Promise<Response>((_, reject) => {
    init?.signal?.addEventListener('abort', () => reject(init.signal!.reason));
  });

beforeEach(() => {
  vi.useFakeTimers();
  Object.assign(connection, { unreachable: false, loads: 0, failedLoads: 0 });
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it('passes on whatever the platform answers, its own errors included', async () => {
  for (const status of [200, 401, 404, 500]) {
    vi.stubGlobal('fetch', async () => json(status));
    expect((await send('/x')).status).toBe(status);
  }
  expect(connection).toMatchObject({ unreachable: false, loads: 4, failedLoads: 0 });
});

it('tells a missing server from an answer', async () => {
  const gateway = async () => new Response('Bad gateway', { status: 502 });
  const refused = async () => Promise.reject(new TypeError('Failed to fetch'));
  for (const fetch of [gateway, refused]) {
    vi.stubGlobal('fetch', fetch);
    await expect(send('/x')).rejects.toBeInstanceOf(UnreachableError);
  }
  expect(connection).toMatchObject({ unreachable: true, failedLoads: 2 });

  vi.stubGlobal('fetch', async () => json(200));
  await send('/x');
  expect(connection.unreachable).toBe(false);
});

it('does not count background reads and writes as missing page data', async () => {
  vi.stubGlobal('fetch', async () => Promise.reject(new TypeError('Failed to fetch')));
  await expect(send('/x', {}, true)).rejects.toThrow();
  await expect(send('/x', { method: 'PUT' })).rejects.toThrow();
  expect(connection).toMatchObject({ unreachable: true, failedLoads: 0 });
});

it('gives up a read within seconds when nobody answers', async () => {
  vi.stubGlobal('fetch', silent);
  // AbortSignal.timeout is not a fake timer.
  vi.spyOn(AbortSignal, 'timeout').mockImplementation((ms) => {
    const controller = new AbortController();
    setTimeout(() => controller.abort(), ms);
    return controller.signal;
  });
  const read = expect(send('/x')).rejects.toBeInstanceOf(UnreachableError);
  await vi.advanceTimersByTimeAsync(8000);
  await read;
});

it('waits for a slow read while the server answers the ping', async () => {
  vi.stubGlobal('fetch', (url: string, init?: RequestInit) =>
    url.endsWith('/system/config')
      ? Promise.resolve(json(200))
      : new Promise<Response>((resolve, reject) => {
          init?.signal?.addEventListener('abort', () => reject(init.signal!.reason));
          setTimeout(() => resolve(json(200)), 30_000);
        })
  );
  const read = send('/slow');
  await vi.advanceTimersByTimeAsync(30_000);
  expect((await read).status).toBe(200);
  expect(connection.unreachable).toBe(false);
});
