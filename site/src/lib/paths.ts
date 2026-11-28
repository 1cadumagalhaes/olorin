export type Locale = 'en' | 'pt-br';
export type Page = 'home' | 'docs' | 'changelog';

export const routes: Record<Locale, Record<Page, string>> = {
  en: { home: '/', docs: '/docs/', changelog: '/changelog/' },
  'pt-br': { home: '/pt-br/', docs: '/pt-br/docs/', changelog: '/pt-br/changelog/' },
};

export function relativePrefix(depth: number): string {
  if (!Number.isInteger(depth) || depth < 0) throw new RangeError('depth must be a non-negative integer');
  return depth === 0 ? './' : '../'.repeat(depth);
}

function pageDepth(page: Page, locale: Locale): number {
  return (page === 'home' ? 0 : 1) + (locale === 'pt-br' ? 1 : 0);
}

export function pageHref(from: Page, fromLocale: Locale, target: Page, targetLocale: Locale = fromLocale): string {
  const prefix = relativePrefix(pageDepth(from, fromLocale));
  const targetPath = routes[targetLocale][target].replace(/^\/+/, '');
  return targetPath ? `${prefix}${targetPath}` : prefix;
}

export function assetHref(from: Page, locale: Locale, assetPath: string): string {
  const cleanPath = assetPath.replace(/^\/+/, '');
  return `${relativePrefix(pageDepth(from, locale))}${cleanPath}`;
}

export function llmsHref(from: Page, locale: Locale): string {
  return `${relativePrefix(pageDepth(from, locale))}llms.txt`;
}

export function absoluteUrl(siteUrl: string, route: string): string {
  return new URL(route.replace(/^\/+/, ''), siteUrl.endsWith('/') ? siteUrl : `${siteUrl}/`).href;
}

export function alternates(siteUrl: string, page: Page): { en: string; ptBR: string; xDefault: string } {
  return {
    en: absoluteUrl(siteUrl, routes.en[page]),
    ptBR: absoluteUrl(siteUrl, routes['pt-br'][page]),
    xDefault: absoluteUrl(siteUrl, routes.en[page]),
  };
}
