import { reactive } from 'vue';
import { i18n } from '@/i18n';

const PING_URL = '/api/v1/system/config';
/** How long a read may stay unanswered before asking whether anybody is there. */
const SLOW_MS = 4000;
const PING_MS = 4000;

/** Whether the server answers. Kept apart from what it answers. */
export const connection = reactive({
  unreachable: false,
  /** Reads a page asked for that arrived, and that didn't. */
  loads: 0,
  failedLoads: 0,
});

/** The server didn't answer, which says nothing about the session or the data. */
export class UnreachableError extends Error {
  constructor() {
    super(i18n.global.t('connection.unreachable'));
    this.name = 'UnreachableError';
  }
}

/** The platform always explains its errors in JSON. A proxy in front of it doesn't. */
async function isFromProxy(resp: Response): Promise<boolean> {
  if (resp.status < 500) return false;
  return resp
    .clone()
    .json()
    .then(
      () => false,
      () => true
    );
}

export async function ping(): Promise<boolean> {
  try {
    const signal = AbortSignal.timeout(PING_MS);
    return !(await isFromProxy(await fetch(PING_URL, { signal, cache: 'no-store' })));
  } catch {
    return false;
  }
}

/**
 * `fetch` that throws UnreachableError when the server can't be reached. A slow
 * read is only given up once the server doesn't answer a ping either. Writes are
 * never given up: they may still arrive.
 */
export async function send(
  url: string,
  init: RequestInit = {},
  background = false
): Promise<Response> {
  const read = !init.method || init.method === 'GET';
  const controller = new AbortController();
  let answered = false;
  const timer = read
    ? setTimeout(async () => {
        if (!(await ping()) && !answered) controller.abort();
      }, SLOW_MS)
    : undefined;

  try {
    const resp = await fetch(url, read ? { ...init, signal: controller.signal } : init);
    if (await isFromProxy(resp)) throw new Error(`HTTP ${resp.status}`);
    connection.unreachable = false;
    if (read && !background) connection.loads++;
    return resp;
  } catch {
    connection.unreachable = true;
    if (read && !background) connection.failedLoads++;
    throw new UnreachableError();
  } finally {
    answered = true;
    clearTimeout(timer);
  }
}
