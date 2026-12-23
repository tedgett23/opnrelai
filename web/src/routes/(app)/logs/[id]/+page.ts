import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

/** Links from before logs opened beside the list. */
export const load: PageLoad = ({ params }) => redirect(307, `/logs?log=${params.id}`);
