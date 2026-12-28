import { expect, it } from 'vitest';
import { readRedirect } from './return-to';

it.each([
  ['/orgs/1/projects/2/editor?tab=a#b', '/orgs/1/projects/2/editor?tab=a#b'],
  [undefined, '/'],
  [['/orgs', '/settings'], '/'],
  ['https://example.test/', '/'],
  ['//example.test/', '/'],
  ['/\\example.test/', '/'],
  ['javascript:alert(1)', '/'],
])('opens %s after signing in as %s', (redirect, path) => {
  expect(readRedirect({ redirect } as any)).toBe(path);
});
