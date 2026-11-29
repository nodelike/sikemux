import { useCallback, useMemo, useRef, useState, type ReactNode, type Ref } from 'react';
import { Image, Platform, ScrollView, StyleSheet, Text, TextInput, View, type TextInputProps, type TextLayoutLine } from 'react-native';

import { namedAgent, OwnMark, useCrew } from '@/devices/Crew';
import { Icon } from '@/ui/Icon';
import { fonts, INVISIBLE_TEXT, isLight, type Palette, useColors, useStyles } from '@/ui/theme';
import { useHostFile } from './hostFiles';
import { IMAGE } from './imageTags';
import { AGENT, type DraftToken } from './mentions';
import { chipWords, locateTokens, pillFitsMark, tokenIcon, type LocatedToken } from './pillLayout';
import type { Attachment } from './uploads';

type Props = Omit<TextInputProps, 'style' | 'placeholder'> & {
  placeholder: string;
  ref?: Ref<TextInput>;
  /** The chips in the text, drawn as rounded pills over the field without disturbing native IME or cursor alignment. */
  tokens?: readonly DraftToken[];
  /** Files currently attached to the draft, so picture pills can render their thumbnails. */
  attachments?: readonly Attachment[];
};

const onHostOnly = (attachment: Attachment) => attachment.path !== undefined && attachment.uri === attachment.path;

function findAttachment(tokenId: string, attachments: readonly Attachment[] | undefined): Attachment | undefined {
  if (!attachments?.length || !tokenId.startsWith(IMAGE)) return undefined;
  const suffix = tokenId.slice(IMAGE.length);
  const exact = attachments.find((file) => file.id === suffix);
  if (exact) return exact;
  if (/^\d+$/.test(suffix)) {
    const byNumber = attachments[Number(suffix) - 1];
    if (byNumber?.kind === 'image') return byNumber;
  }
  return undefined;
}

function ImagePillMark({ attachment }: { attachment: Attachment | undefined }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const hostOnly = attachment ? onHostOnly(attachment) : false;
  const fetched = useHostFile(attachment?.path ?? '', Boolean(attachment && hostOnly), 96);
  const uri = attachment ? (hostOnly ? fetched : attachment.uri) : undefined;
  if (uri) return <Image source={{ uri }} style={styles.pillThumb} resizeMode="cover" accessibilityIgnoresInvertColors />;
  return <Icon name="IconImage" size={11} color={colors.tertiary} />;
}

function ComposerPill({
  token,
  raw,
  left,
  top,
  width,
  height,
  attachments,
}: {
  token: DraftToken;
  raw: string;
  left: number;
  top: number;
  width: number;
  height: number;
  attachments?: readonly Attachment[];
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const crew = useCrew();
  const isImage = token.id.startsWith(IMAGE);
  const isAgent = token.id.startsWith(AGENT);
  const { key } = chipWords(token.id, token.label ?? raw);
  const showMark = pillFitsMark(raw, key, width, isImage);
  const fontSize = isImage ? 12 : showMark ? 11.5 : 12;

  let mark: ReactNode = null;
  if (showMark) {
    if (isImage) {
      mark = <ImagePillMark attachment={findAttachment(token.id, attachments)} />;
    } else if (isAgent) {
      const known = namedAgent(crew, token.id.slice(AGENT.length));
      mark = known ? (
        <OwnMark agentId={known.id} provider={known.provider} chief={known.chief} face={known.face} size={12} still />
      ) : (
        <Icon name="IconAgent" size={11} color={colors.tertiary} />
      );
    } else {
      mark = <Icon name={tokenIcon(token.id)} size={11} color={colors.tertiary} />;
    }
  }

  return (
    <View style={[styles.pill, { left, top, width, height }]} pointerEvents="none">
      {mark ? <View style={styles.pillMark}>{mark}</View> : null}
      <Text style={[styles.pillText, { fontSize }]} numberOfLines={1}>
        {key}
      </Text>
    </View>
  );
}

function validTokens(text: string, tokens: readonly DraftToken[] | undefined): DraftToken[] {
  if (!tokens?.length || !text) return [];
  const out: DraftToken[] = [];
  let cursor = 0;
  for (const token of [...tokens].sort((a, b) => a.start - b.start)) {
    const start = Math.max(cursor, Math.min(token.start, text.length));
    const end = Math.max(start, Math.min(token.end, text.length));
    if (end <= start) continue;
    out.push({ ...token, start, end });
    cursor = end;
  }
  return out;
}

/**
 * The chat composer's text field. Android sizes a field by its text alone, so an empty one
 * would cut off a placeholder that wraps; a hidden copy of the placeholder sets its height.
 * When tokens are present on native, a pixel-aligned mirror layer draws rounded pills over
 * the exact token spans while keeping `TextInput` on a normal `value` prop for reliable IME.
 */
export function ComposerInput({ placeholder, value, ref, tokens, attachments, onContentSizeChange, ...props }: Props) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const [placeholderHeight, setPlaceholderHeight] = useState(0);
  const [lines, setLines] = useState<TextLayoutLine[]>([]);
  const [widths, setWidths] = useState<Record<string, number>>({});
  const scrollRef = useRef<ScrollView>(null);
  const lastHeight = useRef(0);
  const empty = !value;
  const activeTokens = useMemo(() => validTokens(value ?? '', tokens), [value, tokens]);
  const pillMode = activeTokens.length > 0 && Boolean(value) && Platform.OS !== 'web';

  const located = useMemo(
    () => (pillMode && value ? locateTokens(value, activeTokens, lines) : []),
    [pillMode, value, activeTokens, lines],
  );

  const measureKeys = useMemo(() => {
    if (!located.length) return [];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const item of located) {
      if (widths[item.raw] === undefined && !seen.has(item.raw)) {
        seen.add(item.raw);
        out.push(item.raw);
      }
      if (item.prefix) {
        const combined = item.prefix + item.raw;
        if (widths[combined] === undefined && !seen.has(combined)) {
          seen.add(combined);
          out.push(combined);
        }
      }
    }
    return out;
  }, [located, widths]);

  const recordWidth = useCallback((sample: string, measured: number) => {
    setWidths((prev) => {
      if (prev[sample] === measured) return prev;
      const entries = Object.entries(prev);
      const next = entries.length > 64 ? Object.fromEntries(entries.slice(-32)) : { ...prev };
      next[sample] = measured;
      return next;
    });
  }, []);

  if (Platform.OS === 'web') {
    return (
      <View>
        {empty ? (
          <Text
            style={[styles.input, styles.measure]}
            onLayout={(event) => setPlaceholderHeight(event.nativeEvent.layout.height)}
            importantForAccessibility="no-hide-descendants"
            accessibilityElementsHidden>
            {placeholder}
          </Text>
        ) : null}
        <TextInput
          ref={ref}
          value={value}
          placeholder={placeholder}
          placeholderTextColor={colors.inkFaint}
          multiline
          selectionColor={colors.accent}
          cursorColor={colors.accent}
          keyboardAppearance={isLight(colors) ? 'light' : 'dark'}
          style={[styles.input, empty && { minHeight: Math.max(MIN_HEIGHT, placeholderHeight) }]}
          onContentSizeChange={onContentSizeChange}
          {...props}
        />
      </View>
    );
  }

  const readyPills: { item: LocatedToken; left: number; top: number; width: number; height: number }[] = [];
  const coveredStarts = new Set<number>();
  if (pillMode) {
    for (const item of located) {
      const rawWidth = widths[item.raw];
      const combinedWidth = item.prefix ? widths[item.prefix + item.raw] : rawWidth;
      if (rawWidth === undefined || combinedWidth === undefined || rawWidth <= 0) continue;
      const prefixWidth = item.prefix ? Math.max(0, combinedWidth - rawWidth) : 0;
      readyPills.push({
        item,
        left: item.line.x + prefixWidth - 1,
        top: item.line.y,
        width: rawWidth + 2,
        height: Math.max(18, Math.round(item.line.height)),
      });
      coveredStarts.add(item.token.start);
    }
  }

  const text = value ?? '';
  const mirrorRuns: ReactNode[] = [];
  if (pillMode) {
    let cursor = 0;
    for (const token of activeTokens) {
      if (token.start > cursor) mirrorRuns.push(text.slice(cursor, token.start));
      const covered = coveredStarts.has(token.start);
      mirrorRuns.push(
        <Text key={token.start} style={covered ? styles.hiddenToken : styles.fallbackToken}>
          {text.slice(token.start, token.end)}
        </Text>,
      );
      cursor = token.end;
    }
    if (cursor < text.length) mirrorRuns.push(text.slice(cursor));
  }

  return (
    <ScrollView
      ref={scrollRef}
      style={styles.scroll}
      nestedScrollEnabled
      keyboardShouldPersistTaps="handled"
      showsVerticalScrollIndicator={false}>
      <View style={styles.stage}>
        <View style={[styles.inner, empty && { minHeight: Math.max(MIN_HEIGHT - 12, placeholderHeight) }]}>
          {empty ? (
            <Text
              key="placeholder"
              style={styles.placeholderMeasure}
              onLayout={(event) => setPlaceholderHeight(event.nativeEvent.layout.height)}
              importantForAccessibility="no-hide-descendants"
              accessibilityElementsHidden>
              {placeholder}
            </Text>
          ) : pillMode ? (
            <Text
              key="mirror"
              style={styles.mirrorText}
              textBreakStrategy="simple"
              android_hyphenationFrequency="none"
              onTextLayout={(event) => setLines(event.nativeEvent.lines)}
              importantForAccessibility="no-hide-descendants"
              accessibilityElementsHidden>
              {mirrorRuns}
              {text.endsWith('\n') ? '\u200B' : null}
            </Text>
          ) : null}
          {pillMode
            ? readyPills.map(({ item, left, top, width, height }) => (
                <ComposerPill
                  key={`${item.token.start}:${item.token.id}`}
                  token={item.token}
                  raw={item.raw}
                  left={left}
                  top={top}
                  width={width}
                  height={height}
                  attachments={attachments}
                />
              ))
            : null}
          {pillMode && measureKeys.length ? (
            <View
              key="measure"
              style={styles.measureHost}
              pointerEvents="none"
              importantForAccessibility="no-hide-descendants"
              accessibilityElementsHidden>
              {measureKeys.map((sample) => (
                <Text
                  key={sample}
                  style={styles.measureSample}
                  numberOfLines={1}
                  onLayout={(event) => recordWidth(sample, event.nativeEvent.layout.width)}>
                  {sample}
                </Text>
              ))}
            </View>
          ) : null}
          <TextInput
            key="field"
            ref={ref}
            value={value}
            placeholder={placeholder}
            placeholderTextColor={colors.inkFaint}
            multiline
            scrollEnabled={false}
            textBreakStrategy="simple"
            selectionColor={colors.accent}
            cursorColor={colors.accent}
            underlineColorAndroid="transparent"
            keyboardAppearance={isLight(colors) ? 'light' : 'dark'}
            style={[styles.nativeInput, pillMode ? styles.mirrorInput : styles.plainInput]}
            onContentSizeChange={(event) => {
              onContentSizeChange?.(event);
              const nextHeight = event.nativeEvent.contentSize.height;
              if (nextHeight > lastHeight.current && nextHeight > MAX_HEIGHT - 16) {
                scrollRef.current?.scrollToEnd({ animated: false });
              }
              lastHeight.current = nextHeight;
            }}
            {...props}
          />
        </View>
      </View>
    </ScrollView>
  );
}

const MIN_HEIGHT = 44;
const MAX_HEIGHT = 160;

const makeStyles = (colors: Palette) => {
  const fontBase = {
    fontFamily: fonts.ui,
    fontSize: 14.5,
    lineHeight: 20,
    ...Platform.select({ android: { includeFontPadding: false, textAlignVertical: 'top' as const } }),
  };
  return StyleSheet.create({
    input: {
      minHeight: MIN_HEIGHT,
      maxHeight: MAX_HEIGHT,
      paddingHorizontal: 8,
      paddingTop: 6,
      paddingBottom: 6,
      color: colors.ink,
      ...fontBase,
    },
    scroll: { maxHeight: MAX_HEIGHT },
    stage: { minHeight: MIN_HEIGHT, paddingHorizontal: 8, paddingTop: 6, paddingBottom: 6, overflow: 'hidden' },
    inner: { position: 'relative', minHeight: MIN_HEIGHT - 12 },
    mirrorText: {
      color: colors.ink,
      ...fontBase,
    },
    nativeInput: {
      padding: 0,
      margin: 0,
      ...fontBase,
    },
    plainInput: {
      minHeight: MIN_HEIGHT - 12,
      color: colors.ink,
    },
    mirrorInput: {
      ...StyleSheet.absoluteFill,
      color: INVISIBLE_TEXT,
    },
    hiddenToken: { color: INVISIBLE_TEXT },
    fallbackToken: { color: colors.ink, backgroundColor: colors.active },
    pill: {
      position: 'absolute',
      flexDirection: 'row',
      alignItems: 'center',
      justifyContent: 'center',
      gap: 3,
      paddingHorizontal: 3,
      borderRadius: 5,
      backgroundColor: colors.active,
      overflow: 'hidden',
    },
    pillMark: { width: 13, alignItems: 'center', justifyContent: 'center', flexShrink: 0 },
    pillThumb: { width: 13, height: 13, borderRadius: 3 },
    pillText: {
      fontFamily: fonts.uiMedium,
      color: colors.ink,
      flexShrink: 1,
      ...Platform.select({ android: { includeFontPadding: false } }),
    },
    measure: { position: 'absolute', left: 0, right: 0, opacity: 0 },
    placeholderMeasure: { position: 'absolute', left: 0, right: 0, opacity: 0, ...fontBase },
    measureHost: {
      position: 'absolute',
      left: 0,
      top: 0,
      width: 2000,
      opacity: 0,
      flexDirection: 'column',
      alignItems: 'flex-start',
    },
    measureSample: { ...fontBase },
  });
};
