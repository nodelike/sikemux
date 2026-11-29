import { useContext } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { router } from 'expo-router';

import type {
  AccountMove,
  AgentNotice,
  ChatPart,
  ContextHandoff,
  HandoffSide,
  TaskNotice as Notice,
  WorkerPage,
} from '@shared/wire.generated';
import { useT, type Translate } from '@/i18n';
import { agentLabel, useAgentBrand, useMakerBrand } from '@shared/agents/catalog';
import { haptics } from '@/ui/haptics';
import { AgentIcon, Icon, MakerIcon } from '@/ui/Icon';
import { fonts, type Palette, useColors, useStyles } from '@/ui/theme';
import { useFold } from './folds';
import { GoalLine } from './GoalLine';
import { HostContext } from './hostFiles';
import { SignInNotice } from './SignInNotice';
import { ClosedCardLine, DecidedLineRow, OverruledLine, RuleLine, WeekLine } from './ChiefLines';

function stateWord(state: Notice['state'], t: Translate): string {
  if (state === 'completed') return t('completed');
  if (state === 'failed') return t('failed');
  return t('stopped');
}

export function TaskNotice({ id, notice }: { id: string; notice: Notice }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const [open, setOpen] = useFold(`notice/${id}`, false);
  const summary = notice.summary?.trim();
  const state = stateWord(notice.state, t);
  return (
    <Pressable
      onPress={summary ? () => setOpen(!open) : undefined}
      disabled={!summary}
      style={styles.notice}
      accessibilityRole={summary ? 'button' : undefined}
      accessibilityLabel={`${notice.name} ${state}${summary ? `. ${summary}` : ''}`}
      accessibilityState={summary ? { expanded: open } : undefined}>
      <View style={styles.noticeHead}>
        <Icon name={notice.taskType === 'workflow' ? 'IconWorkflow' : 'IconTimer'} size={12} color={colors.inkDim} />
        <Text style={styles.noticeName} numberOfLines={1}>
          {notice.name}
        </Text>
        <Text style={[styles.noticeState, notice.state === 'failed' && { color: colors.danger }]}>{state}</Text>
        {summary && !open ? (
          <Text style={styles.noticeInline} numberOfLines={1}>
            {summary}
          </Text>
        ) : null}
      </View>
      {summary && open ? (
        <Text style={styles.noticeSummary} selectable>
          {summary}
        </Text>
      ) : null}
    </Pressable>
  );
}

export function AgentNoticeLine({ notice }: { notice: AgentNotice }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  if (notice.goal) return <GoalLine notice={notice} goal={notice.goal} />;
  if (notice.overruled) return <OverruledLine overruled={notice.overruled} />;
  if (notice.decided) return <DecidedLineRow decided={notice.decided} />;
  if (notice.week) return <WeekLine week={notice.week} />;
  if (notice.ruleChange) return <RuleLine line={notice.ruleChange} />;
  if (notice.signIn) return <SignInNotice card={notice.signIn} />;
  if (notice.closedCard) return <ClosedCardLine closed={notice.closedCard} />;
  const tint = notice.severity === 'error' ? colors.danger : notice.severity === 'warning' ? colors.warn : colors.inkDim;
  return (
    <View style={styles.notice} accessible accessibilityLabel={`${notice.title}${notice.description ? `. ${notice.description}` : ''}`}>
      <View style={styles.noticeHead}>
        <Icon name={notice.severity === 'info' ? 'IconInbox' : 'IconWarning'} size={12} color={tint} />
        <Text style={[styles.noticeState, notice.severity === 'error' && { color: tint }]}>{notice.title}</Text>
        {notice.description ? (
          <Text style={styles.noticeInline} numberOfLines={1}>
            {notice.description}
          </Text>
        ) : null}
      </View>
    </View>
  );
}

/** The pages one of the agent's workers showed in a row: a line naming the worker over the pages' card. */
export function WorkerPageLine({ pages }: { pages: WorkerPage[] }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const name = pages[0].name;
  const said =
    pages.length === 1 ? t('@{name} showed an artifact', { name }) : t('@{name} showed {count} artifacts', { name, count: pages.length });
  return (
    <View>
      <View style={styles.notice} accessible accessibilityLabel={said}>
        <View style={styles.noticeHead}>
          <Icon name="IconPresentation" size={12} color={colors.inkDim} />
          <Text style={styles.noticeInline} numberOfLines={1}>
            {said}
          </Text>
        </View>
      </View>
      <PageCard pages={pages} by={name} />
    </View>
  );
}

export function AccountLine({ move }: { move: AccountMove }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const why = move.reason === 'limit' && move.from ? t('{from} reached its usage limit', { from: move.from }) : null;
  const said = t('Moved to');
  return (
    <View
      style={styles.notice}
      accessible
      accessibilityLabel={`${t('Moved to {account}', { account: move.label })}${why ? `. ${why}` : ''}`}>
      <View style={styles.noticeHead}>
        <Icon name="IconUser" size={12} color={colors.inkDim} />
        <Text style={styles.noticeState}>{said}</Text>
        <Text style={[styles.noticeName, styles.noticeWords]} numberOfLines={1}>
          {move.label}
        </Text>
        {why ? (
          <Text style={styles.noticeInline} numberOfLines={1}>
            {why}
          </Text>
        ) : null}
      </View>
    </View>
  );
}

/** Where the chat went on with another model or agent, handed what it said: one quiet line between rules. */
export function ContextHandoffLine({ handoff }: { handoff: ContextHandoff }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const said = t('Context handoff');
  const name = (side: HandoffSide) => side.model ?? agentLabel(side.agent);
  return (
    <View style={styles.handoff} accessible accessibilityLabel={`${said}: ${name(handoff.from)} → ${name(handoff.to)}`}>
      <View style={styles.rule} />
      <Icon name="IconSwap" size={12} color={colors.inkFaint} />
      <Text style={styles.handoffWords}>{said}</Text>
      <HandoffEnd side={handoff.from} name={name(handoff.from)} />
      <Text style={styles.handoffWords}>→</Text>
      <HandoffEnd side={handoff.to} name={name(handoff.to)} />
      <View style={styles.rule} />
    </View>
  );
}

function HandoffEnd({ side, name }: { side: HandoffSide; name: string }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const makerBrand = useMakerBrand(side.maker);
  const agentBrand = useAgentBrand(side.agent);
  const tint = makerBrand ?? agentBrand ?? colors.inkDim;
  return (
    <View style={styles.handoffEnd}>
      <MakerIcon maker={side.maker} provider={side.agent} size={12} />
      <Text style={[styles.handoffWords, { flexShrink: 1, color: tint }]} numberOfLines={1}>
        {name}
      </Text>
    </View>
  );
}

/** The account smart accounts picked for a chat about to start, and why, in one quiet centred line. */
export function SmartPick({ move, provider }: { move: AccountMove; provider: string }) {
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View
      style={styles.pick}
      accessible
      accessibilityLabel={`${t('Smart pick: {account}', { account: move.label })}${move.placed ? `. ${move.placed}` : ''}`}>
      <View style={styles.pickHead}>
        <AgentIcon provider={provider} size={12} />
        <Text style={styles.pickName} numberOfLines={1}>
          {move.label}
        </Text>
        <Text style={styles.pickCaps}>{t('Smart pick')}</Text>
      </View>
      {move.placed ? <Text style={styles.pickWhy}>{move.placed}</Text> : null}
    </View>
  );
}

export type PageRef = NonNullable<Extract<ChatPart, { kind: 'tool' }>['page']>;

export function PageCard({ pages, by, core }: { pages: Pick<PageRef, 'id' | 'title'>[]; by?: string; core?: string }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const host = useContext(HostContext);
  const target = core ?? host;
  const place = by ? t("@{name}'s artifact", { name: by }) : t('In Artifacts');
  const open = (page: Pick<PageRef, 'id' | 'title'>) => {
    if (!target || !page.id) return;
    haptics.tap();
    router.push({ pathname: '/device/[core]/page/[id]', params: { core: target, id: page.id, title: page.title } });
  };
  return (
    <View style={styles.pages}>
      {pages.map((page, at) => {
        const tappable = Boolean(target && page.id);
        const content = (
          <>
            <Icon name="IconPresentation" size={14} color={colors.inkDim} />
            <View style={styles.pageWords}>
              <Text style={styles.pageTitle} numberOfLines={2} ellipsizeMode="tail">
                {page.title}
              </Text>
              <Text style={styles.pageWhere} numberOfLines={1}>
                {place}
              </Text>
            </View>
            {tappable ? <Icon name="IconChevron" size={13} color={colors.tertiary} /> : null}
          </>
        );
        if (!tappable) {
          return (
            <View
              key={page.id || at}
              style={[styles.page, at > 0 && styles.pageDivided]}
              accessible
              accessibilityLabel={t('Artifact {title}, {place}', { title: page.title, place })}>
              {content}
            </View>
          );
        }
        return (
          <Pressable
            key={page.id || at}
            onPress={() => open(page)}
            style={({ pressed }) => [styles.page, at > 0 && styles.pageDivided, pressed && { backgroundColor: colors.active }]}
            accessibilityRole="button"
            accessibilityLabel={t('Open artifact {title}, {place}', { title: page.title, place })}>
            {content}
          </Pressable>
        );
      })}
    </View>
  );
}

const makeStyles = (colors: Palette) => {
  return StyleSheet.create({
    pages: {
      alignSelf: 'stretch',
      marginVertical: 6,
      borderRadius: 10,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: colors.raised,
      overflow: 'hidden',
    },
    page: { flexDirection: 'row', alignItems: 'center', gap: 10, paddingVertical: 8, paddingHorizontal: 10 },
    pageDivided: { borderTopWidth: 1, borderTopColor: colors.border },
    pageWords: { flex: 1, gap: 2 },
    pageTitle: { fontFamily: fonts.uiMedium, fontSize: 14, color: colors.ink },
    pageWhere: { fontFamily: fonts.ui, fontSize: 12, color: colors.inkFaint },
    notice: { gap: 2, marginVertical: 2, paddingVertical: 4, paddingLeft: 12 },
    handoff: { flexDirection: 'row', alignItems: 'center', gap: 6, marginVertical: 6, minHeight: 18 },
    handoffEnd: { flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 1, minWidth: 0 },
    handoffWords: { flexShrink: 0, fontFamily: fonts.ui, fontSize: 12, color: colors.inkFaint },
    rule: { flex: 1, minWidth: 12, height: StyleSheet.hairlineWidth, backgroundColor: colors.border },
    noticeHead: { flexDirection: 'row', alignItems: 'center', gap: 8, minHeight: 18 },
    pick: { alignItems: 'center', gap: 4, paddingTop: 40, paddingHorizontal: 16 },
    pickHead: { flexDirection: 'row', alignItems: 'center', gap: 7 },
    pickName: { flexShrink: 1, fontFamily: fonts.uiMedium, fontSize: 12.5, color: colors.ink },
    pickCaps: { fontFamily: fonts.uiMedium, fontSize: 10, letterSpacing: 1.6, textTransform: 'uppercase', color: colors.tertiary },
    pickWhy: { fontFamily: fonts.ui, fontSize: 12, color: colors.inkFaint, textAlign: 'center' },
    noticeName: { flexShrink: 1, fontFamily: fonts.mono, fontSize: 12, color: colors.ink },
    noticeWords: { fontFamily: fonts.ui, fontSize: 12.5 },
    noticeState: { flexShrink: 0, fontFamily: fonts.ui, fontSize: 12.5, color: colors.inkDim },
    noticeInline: { flexShrink: 1, minWidth: 0, fontFamily: fonts.ui, fontSize: 12.5, color: colors.inkDim },
    noticeSummary: { paddingLeft: 20, fontFamily: fonts.ui, fontSize: 12.5, lineHeight: 18, color: colors.inkDim },
  });
};
