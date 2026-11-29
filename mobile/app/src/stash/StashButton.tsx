import { Platform, Pressable, StyleSheet, Text, View } from 'react-native';

import { useT } from '@/i18n';
import { Icon } from '@/ui/Icon';
import { fonts, type Palette, useColors, useStyles } from '@/ui/theme';
import { newInStash, useStash } from './store';

/** The composer's way into the stash, counting what came in since the person last looked. */
export function StashButton({ onPress }: { onPress: () => void }) {
  const t = useT();
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const fresh = newInStash(useStash()).length;
  return (
    <Pressable
      onPress={onPress}
      hitSlop={4}
      style={({ pressed }) => [styles.button, pressed && { backgroundColor: colors.active }]}
      accessibilityRole="button"
      accessibilityLabel={fresh ? t('Stash, {count} new', { count: fresh }) : t('Stash')}>
      <Icon name="IconStack" size={16} color={fresh ? colors.ink : colors.inkDim} />
      {fresh ? (
        <View style={styles.count}>
          <Text style={styles.countText}>{fresh > 99 ? '99+' : fresh}</Text>
        </View>
      ) : null}
    </Pressable>
  );
}

const makeStyles = (colors: Palette) =>
  StyleSheet.create({
    button: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 4,
      height: 34,
      minWidth: 32,
      paddingHorizontal: 6,
      borderRadius: 7,
      justifyContent: 'center',
      flexShrink: 0,
    },
    count: {
      minWidth: 17,
      height: 16,
      paddingHorizontal: 5,
      borderRadius: 8,
      backgroundColor: colors.accent,
      alignItems: 'center',
      justifyContent: 'center',
    },
    countText: {
      fontFamily: fonts.uiSemibold,
      fontSize: 10.5,
      color: colors.ground,
      fontVariant: ['tabular-nums'],
      ...Platform.select({ android: { includeFontPadding: false } }),
    },
  });
