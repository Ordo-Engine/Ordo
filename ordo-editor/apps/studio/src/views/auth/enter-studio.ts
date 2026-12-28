import { useRouter } from 'vue-router';
import { useAuthStore } from '@/stores/auth';
import { useOrgStore } from '@/stores/org';

/** Opens the studio after signing in. */
export function useEnterStudio() {
  const router = useRouter();
  const auth = useAuthStore();
  const orgs = useOrgStore();

  return async function enter(path: string) {
    // Signing back in keeps what is open, unsaved edits included. For somebody
    // else the stores still hold the last person's organization: start clean.
    if (orgs.currentOrg && auth.user?.id !== auth.lastUserId) {
      window.location.assign(path);
    } else {
      await router.push(path);
    }
  };
}
