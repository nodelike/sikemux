import { useContext } from 'react';
import { Image, StyleSheet } from 'react-native';

import { basename } from '@shared/lib/paths';
import { AGENT_URI, type SentChip, type SentChipKind } from '@shared/wire.generated';
import { namedAgent, openChat, OwnMark, useCrew } from '@/devices/Crew';
import { haptics } from '@/ui/haptics';
import { Icon } from '@/ui/Icon';
import type { IconName } from '@/ui/icons.generated';
import { InlinePill } from '@/ui/InlinePill';
import { useColors } from '@/ui/theme';
import { HostContext, useHostFile } from './hostFiles';
import { useShowImage } from './ImageViewer';
import { chipWords } from './pillLayout';
import type { Attachment } from './uploads';

const WOKEN_URI = 'sikemux://woken/';

function sentChipIcon(kind: SentChipKind): IconName | undefined {
  switch (kind) {
    case 'image':
      return 'IconImage';
    case 'agent':
      return 'IconAgent';
    case 'command':
      return 'IconBolt';
    case 'skill':
      return 'IconBook';
    case 'reply':
      return 'IconReply';
    case 'chat':
      return 'IconMessage';
    case 'issue':
      return 'IconIssue';
    case 'pull':
      return 'IconPullRequest';
    case 'folder':
      return 'IconFolder';
    case 'file':
      return 'IconFile';
    default:
      return undefined;
  }
}

const onHostOnly = (attachment: Attachment) => attachment.path !== undefined && attachment.uri === attachment.path;

function SentImagePill({ chip, sentFiles }: { chip: SentChip; sentFiles: ReadonlyMap<string, Attachment> }) {
  const colors = useColors();
  const show = useShowImage();
  const path = chip.carried ?? '';
  const picked = path ? sentFiles.get(path) : undefined;
  const local = picked && !onHostOnly(picked) ? picked.uri : undefined;
  const thumb = useHostFile(path, Boolean(path && !local), 96);
  const uri = local ?? thumb;
  const { key } = chipWords('image', chip.label);
  const name = picked?.name ?? (path ? basename(path) : key);
  const onPress =
    local || path
      ? () => {
          haptics.select();
          show(local ? { uri: local, name } : { path, name });
        }
      : undefined;

  return (
    <InlinePill
      size={12.5}
      mark={
        uri ? (
          <Image source={{ uri }} style={styles.thumb} resizeMode="cover" accessibilityIgnoresInvertColors />
        ) : (
          <Icon name="IconImage" size={12} color={colors.tertiary} />
        )
      }
      label={key}
      onPress={onPress}
      accessibilityRole={onPress ? 'imagebutton' : 'text'}
      accessibilityLabel={key}
    />
  );
}

function SentAgentPill({ chip }: { chip: SentChip }) {
  const colors = useColors();
  const crew = useCrew();
  const core = useContext(HostContext);
  const carried = chip.carried ?? '';
  const agentId = carried.startsWith(AGENT_URI)
    ? carried.slice(AGENT_URI.length)
    : carried.startsWith(WOKEN_URI)
      ? carried.slice(WOKEN_URI.length)
      : carried;
  const known = namedAgent(crew, agentId || undefined);
  return (
    <InlinePill
      size={12.5}
      mark={
        known ? (
          <OwnMark agentId={known.id} provider={known.provider} chief={known.chief} face={known.face} size={13} still />
        ) : (
          <Icon name="IconAgent" size={12} color={colors.tertiary} />
        )
      }
      label={chip.label}
      onPress={core && agentId ? () => openChat(core, agentId) : undefined}
      accessibilityRole={core && agentId ? 'link' : 'text'}
      accessibilityLabel={chip.label}
    />
  );
}

/** A chip inside a sent user message bubble, matching desktop's `mention_chip`. */
export function SentChipPill({ chip, raw, sentFiles }: { chip: SentChip; raw: string; sentFiles: ReadonlyMap<string, Attachment> }) {
  const colors = useColors();
  if (chip.kind === 'image') return <SentImagePill chip={chip} sentFiles={sentFiles} />;
  if (chip.kind === 'agent') return <SentAgentPill chip={chip} />;
  const icon = sentChipIcon(chip.kind);
  if (!icon) return raw;
  const { key, title } = chipWords(chip.kind, chip.label);
  return <InlinePill size={12.5} mark={<Icon name={icon} size={12} color={colors.tertiary} />} label={key} title={title} />;
}

const styles = StyleSheet.create({
  thumb: { width: 14, height: 14, borderRadius: 3 },
});
