// The WebView owns one active vault. Close admission before waiting for requests
// already sent to the server, including writes triggered by collaboration polling.
let generation = 0;
let accepting = false;
const inFlight = new Set<Promise<Response>>();

export function setVaultRequestsActive(active: boolean) {
    generation++;
    accepting = active;
}

export async function drainVaultRequests() {
    setVaultRequestsActive(false);
    await Promise.allSettled([...inFlight]);
}

export async function vaultFetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
    if (!accepting) throw new Error('Vault requests are paused');
    const destination = organizationDestination();
    if (!destination) throw Error('Slash Server is unavailable for this vault');
    const url = new URL(input instanceof Request ? input.url : String(input));
    const base = new URL(destination.serverUrl);
    const prefix = base.pathname.replace(/\/$/, '') + '/api/v2/';
    if (url.origin !== base.origin || !url.pathname.startsWith(prefix)) throw Error('Organization destination mismatch');
    const route = url.pathname.slice(prefix.length);
    const ids = url.searchParams.getAll('vault_id');
    if (typeof init?.body === 'string' && new Headers(init.headers).get('Content-Type')?.includes('application/json')) {
        const body = JSON.parse(init.body);
        if (body?.vault_id) ids.push(body.vault_id);
        if (route === 'auth/connect' && (body.username !== destination.username || body.invite_code)) throw Error('Vault account mismatch');
    }
    if (ids.some(id => id !== destination.vaultId)) throw Error('Organization vault mismatch');
    if (['team/create','auth/pair','server/pin','server/request-new-code'].includes(route)) throw Error('Personal server pairing is retired');
    const started = generation;
    const request = fetch(input, {...init, redirect: "error"});
    inFlight.add(request);
    try {
        const response = await request;
        if (generation !== started) throw new Error('Vault session changed');
        return response;
    } finally {
        inFlight.delete(request);
    }
}

export interface OrganizationDestination {
    serverUrl: string;
    vaultId: string;
    userId: string;
    username: string;
    teamName: string;
    generation?: string;
}

let organization: OrganizationDestination | null = null;
let activeRoot: string | null = null;

export function setServerDestination(value: OrganizationDestination | null, root: string | null) {
    organization = value;
    activeRoot = root;
}

export function organizationDestination(root?: string | null) {
    return accepting && (root === undefined || root === activeRoot) ? organization : null;
}
