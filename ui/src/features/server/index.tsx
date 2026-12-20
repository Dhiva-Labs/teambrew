// The server slice: sign-in, the team server's first-run setup and admin.
import './styles.css';
import { Admin } from './Admin';
import { ServerSetup } from './Setup';
import { SignIn } from './SignIn';

export { ServerBanners, ServerNav } from './Chrome';
export { useMe } from './client';
import { server } from './client';

/** Signs out of the team server, then shows the sign-in page. */
export async function signOut() {
  await server.post('/api/auth/signout', {}).catch(() => undefined);
  location.assign('/signin');
}

export function SignInPage() {
  return <SignIn />;
}

export function ServerSetupPage() {
  return <ServerSetup />;
}

export function AdminPage() {
  return <Admin />;
}
