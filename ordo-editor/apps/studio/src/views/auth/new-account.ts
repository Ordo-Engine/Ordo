/** What is wrong with a new account, as message keys. Empty where nothing is. */
export function checkNewAccount(form: { name: string; password: string; confirm: string }) {
  return {
    name: form.name.trim() ? '' : 'auth.nameRequired',
    password: !form.password
      ? 'auth.passwordRequired'
      : form.password.length < 8
        ? 'auth.passwordTooShort'
        : '',
    confirm: form.confirm === form.password ? '' : 'auth.passwordMismatch',
  };
}
