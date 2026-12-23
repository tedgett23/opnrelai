const EDGE = 8, GAP = 6;

/**
 * Shows an element next to another one, above everything else, so no dialog or table cuts it off.
 * It opens to the side with more room, if there is not enough on the usual one. `--room` is how tall it can be.
 */
export const float = (anchor: () => HTMLElement, up = false) => (el: HTMLElement) => {
	el.popover = 'manual';
	el.showPopover();
	const room = (above: boolean) => {
		const a = anchor().getBoundingClientRect();
		return Math.max(80, (above ? a.top : innerHeight - a.bottom) - GAP - EDGE);
	};
	const wanted = el.offsetHeight;
	const above = room(up) < wanted && room(!up) > room(up) ? !up : up;
	const put = (e?: Event) => {
		if (e?.target instanceof Node && el.contains(e.target)) return;
		const a = anchor().getBoundingClientRect();
		el.style.setProperty('--room', `${room(above)}px`);
		el.style.minWidth = `${a.width}px`;
		el.style.inset = above ? `auto auto ${innerHeight - a.top + GAP}px 0` : `${a.bottom + GAP}px auto auto 0`;
		el.style.left = `${Math.max(EDGE, Math.min(a.left, innerWidth - el.offsetWidth - EDGE))}px`;
	};
	put();
	addEventListener('scroll', put, true);
	addEventListener('resize', put);
	return () => {
		removeEventListener('scroll', put, true);
		removeEventListener('resize', put);
	};
};
