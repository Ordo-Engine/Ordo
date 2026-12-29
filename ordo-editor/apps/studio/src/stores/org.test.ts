import { createPinia, setActivePinia } from 'pinia';
import { beforeEach, expect, it, vi } from 'vitest';
import { invitationApi, memberApi, systemApi } from '@/api/platform-client';
import { useOrgStore } from './org';

vi.hoisted(() => {
  vi.stubGlobal('localStorage', { getItem: () => 'session', setItem() {}, removeItem() {} });
});
vi.mock('@/api/platform-client', () => ({
  systemApi: { getConfig: vi.fn() },
  memberApi: { invite: vi.fn() },
  invitationApi: { create: vi.fn() },
}));

const config = { allow_registration: false, allow_org_creation: false };
const noAccount = Object.assign(new Error('No user'), { code: 'member.user_email_not_found' });
const invitation = {
  id: 'i',
  email: 'new@example.test',
  role: 'editor' as const,
  created_at: '',
  expires_at: '',
  usable: true,
};

beforeEach(() => {
  vi.resetAllMocks();
  setActivePinia(createPinia());
});

it('adds whoever has an account, and drops the link they had', async () => {
  const org = useOrgStore();
  org.invitations = [invitation];
  const member = { ...invitation, user_id: 'u', display_name: 'New', invited_at: '' };
  vi.mocked(memberApi.invite).mockResolvedValue(member);
  expect(await org.inviteMember('org', invitation.email, 'editor')).toBeNull();
  expect(org.members).toEqual([member]);
  expect(org.invitations).toEqual([]);
  expect(invitationApi.create).not.toHaveBeenCalled();
});

it('makes a link for anybody else, also when the server learned to only just now', async () => {
  const org = useOrgStore();
  vi.mocked(memberApi.invite).mockRejectedValue(noAccount);
  vi.mocked(systemApi.getConfig).mockResolvedValue({ ...config, member_invitations: true });
  vi.mocked(invitationApi.create).mockResolvedValue({ invitation, token: 'token' });
  expect(await org.inviteMember('org', invitation.email, 'editor')).toBe('token');
  expect(org.invitations).toEqual([invitation]);
});

it('says what an older server says', async () => {
  const org = useOrgStore();
  vi.mocked(memberApi.invite).mockRejectedValue(noAccount);
  vi.mocked(systemApi.getConfig).mockResolvedValue(config);
  await expect(org.inviteMember('org', invitation.email, 'editor')).rejects.toBe(noAccount);
  expect(invitationApi.create).not.toHaveBeenCalled();
});
