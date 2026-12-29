import { defineStore } from 'pinia';
import { ref, computed } from 'vue';
import { authApi, invitationApi } from '@/api/platform-client';
import type { UserInfo } from '@/api/types';

const TOKEN_KEY = 'ordo_studio_token';

export const useAuthStore = defineStore('auth', () => {
  const token = ref<string | null>(localStorage.getItem(TOKEN_KEY));
  const user = ref<UserInfo | null>(null);

  /** Who was signed in before, to tell the same person coming back from somebody else. */
  const lastUserId = ref<string | null>(null);

  const isLoggedIn = computed(() => !!token.value);

  function setToken(t: string) {
    token.value = t;
    localStorage.setItem(TOKEN_KEY, t);
  }

  function clearAuth() {
    lastUserId.value = user.value?.id ?? null;
    token.value = null;
    user.value = null;
    localStorage.removeItem(TOKEN_KEY);
  }

  async function login(email: string, password: string) {
    const resp = await authApi.login(email, password);
    setToken(resp.token);
    user.value = resp.user;
    return resp;
  }

  async function register(email: string, password: string, displayName: string) {
    const resp = await authApi.register(email, password, displayName);
    setToken(resp.token);
    user.value = resp.user;
    return resp;
  }

  /** Creates the account an invitation is for. Returns the organization it leads to. */
  async function registerInvited(invitation: string, password: string, displayName: string) {
    const resp = await invitationApi.register(invitation, password, displayName);
    setToken(resp.token);
    user.value = resp.user;
    return resp.org_id;
  }

  async function fetchMe() {
    if (!token.value) return;
    try {
      user.value = await authApi.me(token.value);
    } catch (e: any) {
      if (e.status === 401) clearAuth();
    }
  }

  async function updateProfile(patch: { display_name?: string }) {
    if (!token.value) return;
    user.value = await authApi.updateProfile(token.value, patch);
  }

  async function changePassword(currentPassword: string, newPassword: string) {
    if (!token.value) return;
    await authApi.changePassword(token.value, currentPassword, newPassword);
  }

  function logout() {
    clearAuth();
  }

  return {
    token,
    user,
    lastUserId,
    isLoggedIn,
    login,
    register,
    registerInvited,
    fetchMe,
    updateProfile,
    changePassword,
    logout,
  };
});
