import { ref } from 'vue';
import type { Lang } from '@ordo-engine/editor-vue';

export function getPreference(key: string) {
  try {
    return localStorage.getItem('ordo.playground.' + key);
  } catch {
    return null;
  }
}
export function setPreference(key: string, value: string) {
  try {
    localStorage.setItem('ordo.playground.' + key, value);
    return true;
  } catch {
    return false;
  }
}
export function detectLocale(): Lang {
  const query = new URLSearchParams(location.search);
  const value =
    query.get('lang') || query.get('locale') || getPreference('language') || navigator.language;
  if (/^zh[-_](tw|hk|hant|mo)/i.test(value)) return 'zh-TW';
  return /^zh/i.test(value) ? 'zh-CN' : 'en';
}
export const lang = ref<Lang>(detectLocale());
export type Text = (cn: string, en: string, tw?: string) => string;
export const t: Text = (cn, en, tw = cn) =>
  lang.value === 'en' ? en : lang.value === 'zh-TW' ? tw : cn;
export function resultLabel(code: string) {
  const labels: Record<string, string> = {
    PASS: t('交易通过', 'Approved', '交易通過'),
    PENDING_2FA: t('需要双重验证', 'Verify identity', '需要雙重驗證'),
    BLOCKED: t('交易已拦截', 'Blocked', '交易已阻擋'),
    DISCOUNT_CALCULATED: t('折扣已计算', 'Calculated', '折扣已計算'),
    AUTO_REFUND: t('自动退款', 'Auto refund', '自動退款'),
    HUMAN_REVIEW: t('人工复核', 'Manual review', '人工複核'),
    APPROVED: t('支付通过', 'Approved', '付款通過'),
    FAST_APPROVED: t('快速通过', 'Fast approval', '快速通過'),
    PENDING_REVIEW: t('等待复核', 'Pending review', '等待複核'),
    FREE_SHIPPING: t('免运费', 'Free shipping', '免運費'),
    STANDARD_SHIPPING: t('标准运费', 'Standard shipping', '標準運費'),
    NO_MATCH: t('没有匹配', 'No match', '沒有符合的規則'),
  };
  return Object.hasOwn(labels, code) ? labels[code] : code;
}
