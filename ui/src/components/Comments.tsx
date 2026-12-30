// The Comments section: what was said about the song, newest first, with the receiver's reaction.
// Each comment links back to what it was about (showComment), shows the receiver's reply, and can
// put the song back to how it was when the comment was made (revertComment). On a wide screen it is a column on
// the right that folds to a strip; on a phone, a drawer.
import { Anchor, Badge, Box, Button, Drawer, Group, ScrollArea, Stack, Text, Tooltip, UnstyledButton } from '@mantine/core';
import { ActorBadge } from './ActorBadge';
import { IconArrowBackUp, IconChevronLeft, IconChevronRight, IconCornerDownRight, IconPlus } from '@tabler/icons-react';
import type { Comment, Reaction } from '../lib/types';
import { useDaw } from '../state/store';
import { openComment, revertComment, selectionTarget, setCommentsOpen, showComment } from '../state/actions';

function when(s: number) {
  const d = new Date(s * 1000), t = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  return d.toDateString() === new Date().toDateString() ? t : `${d.toLocaleDateString([], { day: 'numeric', month: 'short' })}, ${t}`;
}
function State({ r }: { r?: Reaction | null }) {
  if (!r) return <Tooltip label="Delivered to the webhook; nobody has reacted yet"><Badge size="xs" variant="outline" color="gray">sent</Badge></Tooltip>;
  if (r.reaction === 'eyes') return <Tooltip label={`${r.by} has been looking at it since ${when(r.time)}`}><Badge size="xs" variant="light" color="grape">👀 {r.by}</Badge></Tooltip>;
  return <Tooltip label={`Cleared by ${r.by}, ${when(r.time)}`}><Badge size="xs" variant="light" color="green">✓ {r.by}</Badge></Tooltip>;
}
function Item({ c, after }: { c: Comment; after?: () => void }) {
  const cleared = c.reaction?.reaction === 'cleared';
  return (
    <Box p="xs" style={{ borderBottom: '1px solid var(--line)', opacity: cleared ? 0.55 : 1 }}>
      <Group gap={6} mb={4}>
        {c.reply && !cleared ? <Badge size="xs" variant="light" color="cyan">Replied</Badge> : <State r={c.reaction} />}
        <ActorBadge actor={c.author} title={`Written by ${c.author}`} />
        <Text size="xs" c="dimmed" title={c.revision ? `Made on revision ${c.revision} of the song` : undefined}>{when(c.time)}</Text>
      </Group>
      <Text size="sm" style={{ whiteSpace: 'pre-wrap', wordBreak: 'break-word' }}>{c.text}</Text>
      <Anchor component="button" size="xs" c="cyan.3" mt={4} ta="left" onClick={() => { showComment(c); after?.(); }}
        title="Go back to what this comment was about: the track and clip that were selected, the loop, the playhead and the tab">
        <Group gap={4} wrap="nowrap" align="flex-start"><IconCornerDownRight size={13} style={{ flex: 'none', marginTop: 2 }} /><span>{c.target?.label || 'Show where it was made'}</span></Group>
      </Anchor>
      {c.reply && (
        <Box className="comment-reply" mt={8} pl={8} style={{ borderLeft: '2px solid var(--line)' }}>
          <Group gap={6} mb={2}>
            <ActorBadge actor={c.reply.by} title={`Reply from ${c.reply.by}`} />
            <Text size="xs" c="dimmed">{when(c.reply.time)}</Text>
          </Group>
          <Text size="sm" style={{ whiteSpace: 'pre-wrap', wordBreak: 'break-word' }}>{c.reply.text}</Text>
        </Box>
      )}
      {c.checkpoint && (
        <Group gap={8} mt={8} wrap="nowrap">
          <Button size="compact-xs" variant="default" leftSection={<IconArrowBackUp size={13} />} onClick={() => revertComment(c)}
            title="Put the song back to how it was when this comment was made. Everything changed since then is taken back; undo brings it back.">
            {c.reverted ? 'Revert again' : 'Revert'}
          </Button>
          {c.reverted && <Text size="xs" c="dimmed">Reverted by {c.reverted.by}, {when(c.reverted.time)}</Text>}
        </Group>
      )}
    </Box>
  );
}
function List({ after }: { after?: () => void }) {
  const list = useDaw((s) => s.comments);
  return (
    <Stack gap={0} style={{ flex: 1, minHeight: 0 }}>
      <Box p="xs" style={{ borderBottom: '1px solid var(--line)' }}>
        <Button size="xs" variant="default" fullWidth leftSection={<IconPlus size={14} />} title="Also in every right-click (or long-press) menu, as “Comment…”"
          onClick={() => { openComment(selectionTarget()); after?.(); }}>Comment on the selection</Button>
      </Box>
      <ScrollArea style={{ flex: 1 }} type="auto">
        {list.length ? [...list].reverse().map((c) => <Item key={c.id} c={c} after={after} />)
          : <Text size="sm" c="dimmed" p="sm">No comments yet. Right-click anything to add one.</Text>}
      </ScrollArea>
    </Stack>
  );
}
const useOpenCount = () => useDaw((s) => s.comments.filter((c) => c.reaction?.reaction !== 'cleared').length);

export function CommentsSide() {
  const open = useDaw((s) => s.commentsOpen), n = useOpenCount();
  return (
    <Box component="aside" aria-label="Comments" style={{ flex: 'none', width: open ? 320 : 36, display: 'flex', flexDirection: 'column', minHeight: 0, background: 'var(--bg2)', borderLeft: '1px solid var(--line)', transition: 'width 120ms ease' }}>
      <UnstyledButton onClick={() => setCommentsOpen(!open)} aria-expanded={open} title="Show or hide the comments made on this song"
        style={{ display: 'flex', alignItems: 'center', gap: 8, padding: open ? '9px 12px' : '12px 0', borderBottom: '1px solid var(--line)', fontWeight: 600, flexDirection: open ? 'row' : 'column', height: open ? undefined : '100%', justifyContent: open ? 'flex-start' : 'flex-start' }}>
        {open ? <IconChevronRight size={16} /> : <IconChevronLeft size={16} />}
        <Text size="sm" fw={600} style={open ? undefined : { writingMode: 'vertical-rl' }}>Comments</Text>
        {n > 0 && <Badge size="xs" circle color="accent">{n}</Badge>}
      </UnstyledButton>
      {open && <List />}
    </Box>
  );
}

export function CommentsDrawer() {
  const open = useDaw((s) => s.commentsOpen), n = useOpenCount();
  return (
    <Drawer opened={open} onClose={() => setCommentsOpen(false)} position="right" size="100%" title={n ? `Comments (${n})` : 'Comments'}
      styles={{ body: { padding: 0, height: 'calc(100% - 60px)', display: 'flex', flexDirection: 'column' }, content: { display: 'flex', flexDirection: 'column' } }}>
      <List after={() => setCommentsOpen(false)} />
    </Drawer>
  );
}
