import { createPinia, setActivePinia } from 'pinia';
import { beforeEach, expect, it, vi } from 'vitest';
import { systemApi } from '@/api/platform-client';
import { useSystemStore } from './system';

vi.mock('@/api/platform-client', () => ({ systemApi: { getConfig: vi.fn() } }));
const getConfig = vi.mocked(systemApi.getConfig);
const answer = (open: boolean) => ({ allow_registration: open, allow_org_creation: open });

beforeEach(() => void setActivePinia(createPinia()));

it('tells not knowing from closed, and recovers on a retry', async () => {
  const system = useSystemStore();
  getConfig.mockRejectedValueOnce(new Error('down'));
  await system.fetchConfig();
  expect(system).toMatchObject({ config: null, failed: true, loading: false });

  getConfig.mockResolvedValueOnce(answer(false));
  await system.fetchConfig();
  expect(system).toMatchObject({ config: answer(false), failed: false });
});

it('notices that registration closed after the first account', async () => {
  const system = useSystemStore();
  getConfig.mockResolvedValueOnce(answer(true)).mockResolvedValueOnce(answer(false));
  await system.fetchConfig();
  expect(system.allowRegistration).toBe(true);
  await system.fetchConfig();
  expect(system.allowRegistration).toBe(false);
});

it('keeps the earlier answer when a later read fails', async () => {
  const system = useSystemStore();
  getConfig.mockResolvedValueOnce(answer(true)).mockRejectedValueOnce(new Error('down'));
  await system.fetchConfig();
  await system.fetchConfig();
  expect(system).toMatchObject({ allowRegistration: true, failed: true });
});
