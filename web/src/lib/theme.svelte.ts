// Light, dark, or whatever the computer uses. Remembered in this browser.
export const THEMES = ['system', 'light', 'dark'] as const;
export type Theme = (typeof THEMES)[number];

const saved = localStorage.getItem('theme') as Theme;
let theme = $state<Theme>(THEMES.includes(saved) ? saved : 'system');

// app.css does the rest.
const apply = () => (document.documentElement.dataset.theme = theme);
apply();

export const current = () => theme;
export function next() {
	theme = THEMES[(THEMES.indexOf(theme) + 1) % THEMES.length];
	if (theme === 'system') localStorage.removeItem('theme');
	else localStorage.setItem('theme', theme);
	apply();
}
