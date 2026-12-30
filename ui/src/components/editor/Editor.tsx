import { useEffect, useState } from 'react';
import { Box, Button, Center, Loader, Splitter, Stack, Text, Title } from '@mantine/core';
import { useMediaQuery } from '@mantine/hooks';
import { useLocation } from 'wouter';
import { get, set, useDaw } from '../../state/store';
import { closeProject, openProject } from '../../state/session';
import { HttpError, NotAuthorised } from '../../api/client';
import { errMsg } from '../../lib/ui';
import { PPQ, songEnd } from '../../lib/util';
import { ContextMenuHost } from '../../lib/menu';
import { useShortcuts } from '../../shortcuts';
import { Header } from '../Header';
import { Arrangement } from '../arrange/Arrangement';
import { FullMix } from '../mix/FullMix';
import { Panels, MobileNav } from '../Panels';
import { CommentsSide, CommentsDrawer } from '../Comments';
import { CommentModal } from '../CommentModal';
import { Palette } from '../Palette';
import { LibraryDrawer } from '../library/LibraryDrawer';
import { ContributorsModal } from '../projects/ContributorsModal';

/** Narrow screens get one view at a time, switched from a bar at the bottom. */
export const MOBILE_QUERY = '(max-width: 48em)';

/** A page or project that cannot be shown, with the way back. */
export function NotFound({ what, message }: { what: 'page' | 'project'; message?: string }) {
  const [, go] = useLocation();
  return (
    <Center h="100dvh" p="md">
      <Stack align="center" gap="sm" maw={420}>
        <Title order={3}>{what === 'project' ? 'This project cannot be opened' : 'Nothing here'}</Title>
        <Text c="dimmed" ta="center">{message || (what === 'project' ? 'It does not exist, or you are not one of its contributors.' : 'This address does not lead anywhere.')}</Text>
        <Button color="accent" onClick={() => go('/')}>Back to your projects</Button>
      </Stack>
    </Center>
  );
}

function MobileBody() {
  const view = useDaw((s) => s.mobileView);
  return view === 'arrange' ? <Arrangement /> : <Panels />;
}

/** The editor of one project: it opens the project (song, socket) and closes it when left. */
export function Editor({ pid }: { pid: string }) {
  const mobile = useMediaQuery(MOBILE_QUERY) ?? false;
  const ready = useDaw((s) => s.pid === pid && !!s.project);
  const sharing = useDaw((s) => s.sharing), mix = useDaw((s) => s.mix);
  const [error, setError] = useState<{ message: string; missing: boolean } | null>(null);
  useEffect(() => { set({ mobile, headerW: mobile ? 84 : 250 }); }, [mobile]);
  useEffect(() => {
    let alive = true;
    setError(null);
    openProject(pid).then(() => {
      const p = get().project; if (!alive || !p) return;
      const w = Math.max(200, window.innerWidth - get().headerW - (get().commentsOpen ? 320 : 40));
      set((s) => ({ view: { ...s.view, ppb: Math.max(6, Math.min(40, (w - 30) / (songEnd(p) / PPQ))), scrollX: 0 } }));
    }).catch((e) => { if (alive && !(e instanceof NotAuthorised)) setError({ message: errMsg(e), missing: e instanceof HttpError && (e.status === 404 || e.status === 403) }); });
    return () => { alive = false; closeProject(); };
  }, [pid]);
  useShortcuts();

  if (error) return <NotFound what="project" message={error.missing ? undefined : error.message} />;
  if (!ready) return <Center h="100dvh"><Loader color="accent" type="bars" size="sm" /></Center>;

  return (
    <Box className="app" data-mobile={(mobile && !mix) || undefined}>
      <Header mobile={mobile} />
      {mix ? (
        <Box className="work">
          <FullMix mix={mix} />
          {mobile ? <CommentsDrawer /> : <CommentsSide />}
        </Box>
      ) : mobile ? (
        <Box className="work">
          <Box className="main"><MobileBody /></Box>
          <CommentsDrawer />
        </Box>
      ) : (
        <Box className="work">
          <Splitter orientation="vertical" className="main" lineSize={1} handleColor="dark.4">
            <Splitter.Pane defaultSize={52} min="120px"><Arrangement /></Splitter.Pane>
            <Splitter.Pane defaultSize={48} min="160px"><Panels /></Splitter.Pane>
          </Splitter>
          <CommentsSide />
        </Box>
      )}
      {mobile && !mix && <MobileNav />}
      <CommentModal />
      <Palette />
      <LibraryDrawer />
      {sharing && <ContributorsModal pid={sharing} />}
      <ContextMenuHost />
    </Box>
  );
}
