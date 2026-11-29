import { memo, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { ActivityIndicator, PanResponder, Pressable, StyleSheet, Text, TextInput, View } from 'react-native';
import { SafeAreaView } from 'react-native-safe-area-context';
import { router } from 'expo-router';

import { unknownCommand } from '@shared/chat/composerInput';
import { currentLabel, useAgents, useRecentModels } from '@/chat/sessionConfig';
import { ModelChip } from '@/chat/ModelChip';
import type { ChatRows } from '@shared/chat/rows';
import type { ChatCommandInfo, ChatFailure, ExpiredCache, PermissionAsk } from '@shared/wire.generated';
import { problem } from '@/core/problem';
import { useT } from '@/i18n';
import { haptics } from '@/ui/haptics';
import { Icon } from '@/ui/Icon';
import { fonts, type Palette, useColors, useStyles } from '@/ui/theme';
import { ComposerAttachments } from './Attachments';
import { ComposerInput } from './ComposerInput';
import { AttachSheet } from './AttachSheet';
import { MAX_ATTACHMENTS } from '@shared/wire.generated';
import type { StashItem } from '@/stash/api';
import { StashMenu } from '@/stash/StashMenu';
import { StashButton } from '@/stash/StashButton';
import { StashChip } from '@/stash/StashChip';
import { usePromptStash } from '@/stash/usePromptStash';
import { stashQuery, withoutQuery, type ContextChip } from '@/stash/words';
import type { ChatSession } from './session';
import type { Attachment } from './uploads';
import { useDraft, useDraftTokens } from './useChat';
import { matchingCommands, SIDE_COMMAND, sideQuestion } from './commands';
import { typedMention } from './mentions';
import { MentionMenu } from './MentionMenu';
import { useMentions } from './useMentions';
import { PermissionDock } from '@/chat/PermissionDock';
import { ChatPlace, type Place } from './ChatPlace';
import { ContextRing } from '@/chat/ContextRing';
import { yoloEdge, YoloToggle } from '@/chat/YoloToggle';
import { ConfigSheet } from '@/chat/ConfigSheet';

function Commands({ matches, onPick }: { matches: ChatCommandInfo[]; onPick: (name: string) => void }) {
  const styles = useStyles(makeStyles);
  const t = useT();
  if (!matches.length) return null;
  return (
    <View style={styles.commands} accessibilityRole="menu">
      {matches.map((command) => {
        const description = command === SIDE_COMMAND ? t(SIDE_COMMAND.description) : command.description;
        return (
          <Pressable
            key={command.name}
            onPress={() => onPick(command.name)}
            style={({ pressed }) => [styles.command, pressed && { opacity: 0.8 }]}
            accessibilityRole="menuitem"
            accessibilityLabel={`/${command.name}, ${description}`}>
            <Text style={styles.commandName}>/{command.name}</Text>
            <Text style={styles.commandText} numberOfLines={1}>
              {description}
            </Text>
          </Pressable>
        );
      })}
    </View>
  );
}

/** How far up an empty composer is pulled before it opens the recent prompts. */
const PULL_UP = 18;
/** The composer box's corners, as the Mac's. */
const BOX_RADIUS = 10;

export const Composer = memo(function Composer({
  session,
  core,
  provider,
  running,
  steers,
  model,
  modelsUnread,
  effort,
  speed,
  sessionMode,
  usage,
  expiredCache,
  commands,
  requests,
  answering,
  placeholder,
  permissionMode,
  modeLocked,
  watchOnly,
  offline,
  hostName,
  onSent,
  attachments,
  chips,
  held,
  strip,
  onRecent,
  inputRef,
  place,
}: {
  session: ChatSession;
  /** The host the chat is on. */
  core: string;
  provider: string;
  running: boolean;
  /** Sending while the turn runs steers into it rather than waiting behind it. */
  steers: boolean;
  model: ChatRows['model'];
  /** Why the agent could not say its models, while the chat has not started. */
  modelsUnread?: ChatFailure;
  effort: ChatRows['effort'];
  speed: ChatRows['speed'];
  sessionMode: ChatRows['sessionMode'];
  usage: ChatRows['usage'];
  expiredCache: ExpiredCache | null;
  commands: ChatCommandInfo[];
  /** The permission requests waiting on an answer, the first one shown first. */
  requests: PermissionAsk[];
  answering: ReadonlySet<string>;
  placeholder: string;
  permissionMode: string;
  /** The host would refuse a switch between YOLO and safe now. */
  modeLocked: boolean;
  watchOnly: boolean;
  /** The host is out of reach, so a message is kept until it is back. */
  offline: boolean;
  hostName: string;
  onSent: () => void;
  /** Picked for the next message. */
  attachments: readonly Attachment[];
  /** Stashed links and text picked for the next message. */
  chips: readonly ContextChip[];
  /** The agent's actions held for the person, docked while no permission request is. */
  held: ReactNode;
  /** What is still going, docked on the composer's top edge while nothing more urgent is. */
  strip: ReactNode;
  /** Pulling an empty composer up opens what was sent before; absent when nothing was. */
  onRecent?: () => void;
  /** Lets the screen hand the keyboard to the composer. */
  inputRef?: RefObject<TextInput | null>;
  /** Where the chat runs, said quietly under the box. */
  place?: Place;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const draft = useDraft(session);
  const tokens = useDraftTokens(session);
  const [adding, setAdding] = useState<'files' | 'stash' | false>(false);
  const uploading = attachments.some((attachment) => attachment.upload === 'sending');
  const room = MAX_ATTACHMENTS - attachments.length;
  const [focused, setFocused] = useState(false);
  const [slotWidth, setSlotWidth] = useState<number>();
  const [ringWidth, setRingWidth] = useState(30);
  /** Where the caret sits in the draft, where a picked picture's tag goes. */
  const caret = useRef<number | undefined>(undefined);
  const yolo = permissionMode === 'bypass';
  const ownInput = useRef<TextInput>(null);
  const input = inputRef ?? ownInput;
  const [sheet, setSheet] = useState(false);
  const modelLabel =
    currentLabel(model) ?? (modelsUnread ? (modelsUnread.kind === 'signIn' ? t('Signed out') : t('No models')) : undefined);
  const modelWidth = slotWidth !== undefined ? Math.max(0, slotWidth - (usage ? ringWidth + 2 : 0)) : undefined;
  const openSheet = () => {
    setSheet(true);
    session.readModels();
  };
  const effortLabel = currentLabel(effort);
  const agents = useAgents(core);
  const recentModels = useRecentModels(core, provider);
  const pulls = !draft && onRecent !== undefined;
  const pullUp = useMemo(
    () =>
      PanResponder.create({
        onMoveShouldSetPanResponderCapture: (_, gesture) => pulls && -gesture.dy > PULL_UP && -gesture.dy > Math.abs(gesture.dx) * 2,
        onPanResponderGrant: () => {
          haptics.select();
          onRecent?.();
        },
      }),
    [pulls, onRecent],
  );
  const mentions = useMentions(session, watchOnly ? undefined : typedMention(draft, tokens));
  const dock = requests.length ? (
    <PermissionDock requests={requests} provider={provider} answering={answering} onAnswer={session.answer} />
  ) : (
    held
  );

  const prompt = usePromptStash({
    stash: async () => {
      const id = await session.stashPrompt();
      input.current?.clear();
      return id;
    },
    undo: session.unstashPrompt,
    report: session.report,
  });

  if (watchOnly) {
    return (
      <SafeAreaView edges={['bottom']} style={styles.wrap}>
        {dock ?? strip}
        <View style={[styles.composer, styles.watch]}>
          <Icon name="IconEye" size={17} color={colors.inkDim} />
          <Text style={styles.watchText}>{t('Watching')}</Text>
        </View>
        {place ? <ChatPlace place={place} /> : null}
      </SafeAreaView>
    );
  }

  const matches = matchingCommands(commands, draft);
  const mention = matches.length ? undefined : stashQuery(draft);
  const sendable = Boolean(draft.trim()) || attachments.length > 0 || chips.length > 0;
  const sent = (going: Promise<boolean>) => {
    void going.then((done) => {
      if (!done) return;
      // Clearing the state alone leaves text the keyboard is still composing.
      input.current?.clear();
      session.setDraft('');
      onSent();
    });
  };
  const send = () => {
    const text = draft.trim();
    if (!sendable) return;
    if (uploading) return;
    const aside = sideQuestion(text);
    const unknown = aside === undefined ? unknownCommand(text, commands) : null;
    if (unknown) {
      session.report(t('/{command} is not available in this session', { command: unknown }));
      return;
    }
    if (aside !== undefined && offline) {
      session.report(t('Waiting for {host} to reconnect', { host: hostName }));
      return;
    }
    haptics.tap();
    if (aside !== undefined) {
      void session.startSideChat(aside).then((side) => {
        if (!side) return;
        input.current?.clear();
        session.setDraft('');
        router.push(`/device/${core}/chat/${side}`);
      });
      return;
    }
    sent(session.send(text, steers));
  };

  const attach = (picking: Promise<Attachment[]>) => {
    picking
      .then((picked) => session.attach(picked, caret.current))
      .catch((error: unknown) => session.report(t('could not pick: {problem}', { problem: problem(error) })));
  };

  const fromStash = (items: StashItem[], base = draft) => {
    if (base !== draft) session.setDraft(base);
    session.attachStash(items).catch((error: unknown) => session.report(t('could not attach it: {problem}', { problem: problem(error) })));
  };

  return (
    <SafeAreaView edges={['bottom']} style={styles.wrap}>
      {dock}
      <Commands matches={matches} onPick={(name) => session.setDraft(`/${name} `)} />
      {mention !== undefined ? <StashMenu query={mention} onPick={(item) => fromStash([item], withoutQuery(draft))} /> : null}
      {mentions ? (
        <MentionMenu
          menu={mentions}
          onScope={(trigger) => {
            const at = mentions.typed.start;
            session.setDraft(`${draft.slice(0, at)}${trigger}${draft.slice(at + 1)}`);
          }}
        />
      ) : null}
      {prompt.toast}
      {dock || matches.length || mention !== undefined || mentions ? null : strip}
      <View
        style={[styles.composer, yolo ? styles.yoloComposer : focused && { borderColor: colors.borderSelected }]}
        {...pullUp.panHandlers}>
        {attachments.length || chips.length ? (
          <ComposerAttachments
            attachments={attachments}
            onRemove={session.removeAttachment}
            onRetry={send}
            lead={chips.map((chip) => (
              <StashChip key={chip.uri} chip={chip} onRemove={() => session.removeChip(chip.uri)} />
            ))}
          />
        ) : null}
        <ComposerInput
          ref={input}
          value={draft}
          tokens={tokens}
          attachments={attachments}
          editable={!uploading}
          onChangeText={session.setDraft}
          placeholder={placeholder}
          accessibilityLabel={t('Message')}
          onFocus={() => setFocused(true)}
          onBlur={() => setFocused(false)}
          onSelectionChange={(event) => {
            caret.current = event.nativeEvent.selection.start;
          }}
        />
        <View style={styles.bar}>
          <Pressable
            onPress={() => setAdding('files')}
            disabled={uploading || room <= 0}
            hitSlop={4}
            style={({ pressed }) => [
              styles.add,
              pressed && { backgroundColor: colors.active },
              (uploading || room <= 0) && { opacity: 0.4 },
            ]}
            accessibilityRole="button"
            accessibilityLabel={t('Add photos or files')}
            accessibilityState={{ disabled: uploading || room <= 0 }}>
            <Icon name="IconPlus" size={17} color={colors.inkDim} />
          </Pressable>
          <StashButton onPress={() => setAdding('stash')} />
          <YoloToggle
            core={core}
            mode={permissionMode}
            provider={provider}
            locked={modeLocked}
            onToggle={session.setPermissionMode}
            work={sessionMode}
            onWork={(picker, value) => session.setConfig(picker.id, value)}
          />
          <View
            style={styles.modelSlot}
            onLayout={(event) => {
              const next = Math.floor(event.nativeEvent.layout.width);
              setSlotWidth((prev) => (prev === next ? prev : next));
            }}>
            <ModelChip provider={provider} model={modelLabel} effort={effortLabel} availableWidth={modelWidth} onPress={openSheet} />
            {usage ? (
              <View
                style={styles.ringWrap}
                onLayout={(event) => {
                  const next = Math.ceil(event.nativeEvent.layout.width);
                  setRingWidth((prev) => (prev === next ? prev : next));
                }}>
                <ContextRing
                  usage={usage}
                  provider={provider}
                  summarising={expiredCache?.summarise ? expiredCache.tokens : undefined}
                  onPress={() => setSheet(true)}
                />
              </View>
            ) : null}
          </View>
          {sendable || !running ? (
            <Pressable
              onPress={send}
              onLongPress={sendable ? prompt.stash : undefined}
              hitSlop={4}
              style={[styles.send, !sendable && { opacity: 0.28 }]}
              disabled={uploading}
              accessibilityRole="button"
              accessibilityLabel={
                uploading
                  ? t('Sending files')
                  : offline
                    ? t('Send, waiting for {host}', { host: hostName })
                    : running
                      ? steers
                        ? t('Send to steer this turn')
                        : t('Send after this turn')
                      : t('Send')
              }
              accessibilityHint={sendable ? t('Hold to stash this prompt') : undefined}
              accessibilityState={{ disabled: !sendable, busy: uploading }}>
              {uploading ? (
                <ActivityIndicator size="small" color={colors.ground} />
              ) : (
                <Icon name="IconArrowUp" size={16} color={colors.ground} />
              )}
            </Pressable>
          ) : (
            <Pressable onPress={session.cancel} hitSlop={4} style={styles.send} accessibilityRole="button" accessibilityLabel={t('Stop')}>
              <View style={styles.stop} />
            </Pressable>
          )}
        </View>
      </View>
      {place ? <ChatPlace place={place} /> : null}
      <AttachSheet
        visible={adding !== false}
        stash={adding === 'stash'}
        room={room}
        onClose={() => setAdding(false)}
        onAttach={attach}
        onStash={fromStash}
        onStashPrompt={sendable && !uploading ? prompt.stash : undefined}
      />
      <ConfigSheet
        visible={sheet}
        onClose={() => setSheet(false)}
        provider={provider}
        agents={agents}
        onAgent={(agent) => {
          setSheet(false);
          session.handOff(agent);
        }}
        model={model}
        unread={modelsUnread}
        hostName={hostName}
        effort={effort}
        speed={speed}
        usage={usage}
        expiredCache={expiredCache}
        onSummarise={session.setSummarise}
        onPick={(picker, value) => {
          session.setConfig(picker.id, value);
          if (picker.id === model?.id) setSheet(false);
        }}
        recent={recentModels}
      />
    </SafeAreaView>
  );
});

const makeStyles = (colors: Palette) => {
  return StyleSheet.create({
    wrap: { paddingHorizontal: 10, paddingTop: 8, paddingBottom: 6 },
    composer: { padding: 8, borderRadius: BOX_RADIUS, borderWidth: 1, borderColor: colors.border, backgroundColor: colors.composer },
    yoloComposer: { borderColor: yoloEdge(colors) },
    bar: { flexDirection: 'row', alignItems: 'center', gap: 2, paddingTop: 4 },
    modelSlot: { flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 2, marginRight: 4 },
    ringWrap: { flexShrink: 0 },
    add: { width: 32, height: 34, borderRadius: 17, alignItems: 'center', justifyContent: 'center', flexShrink: 0 },
    send: {
      width: 34,
      height: 34,
      borderRadius: 17,
      backgroundColor: colors.ink,
      alignItems: 'center',
      justifyContent: 'center',
      flexShrink: 0,
    },
    stop: { width: 10, height: 10, borderRadius: 2, backgroundColor: colors.ground },
    watch: { flexDirection: 'row', alignItems: 'center', gap: 10, padding: 14 },
    watchText: { flex: 1, fontFamily: fonts.ui, fontSize: 13.5, lineHeight: 19, color: colors.inkDim },

    commands: { gap: 4, marginBottom: 8 },
    command: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 10,
      minHeight: 40,
      paddingHorizontal: 12,
      borderRadius: 10,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: colors.overlay,
    },
    commandName: { fontFamily: fonts.mono, fontSize: 13, color: colors.accent },
    commandText: { flex: 1, fontFamily: fonts.ui, fontSize: 13, color: colors.tertiary },
  });
};
