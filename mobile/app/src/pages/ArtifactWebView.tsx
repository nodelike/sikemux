import { memo, useMemo } from 'react';
import { StyleSheet, View } from 'react-native';
import { WebView } from 'react-native-webview';

import { openLink } from '@/ui/prompt';
import { useColors } from '@/ui/theme';

const ORIGIN_WHITELIST = ['about:blank', 'data:*'];

function allowRequest(request: { url: string }): boolean {
  const url = request.url;
  if (!url || url === 'about:blank' || url.startsWith('data:')) return true;
  if (/^https?:\/\//i.test(url)) openLink(url);
  return false;
}

export const ArtifactWebView = memo(function ArtifactWebView({
  html,
  ready,
  onReady,
}: {
  html: string;
  ready: boolean;
  onReady: () => void;
}) {
  const colors = useColors();
  const source = useMemo(() => ({ html, baseUrl: 'about:blank' }), [html]);
  const ground = useMemo(() => ({ backgroundColor: colors.ground }), [colors.ground]);
  const containerStyle = useMemo(() => [styles.container, ground], [ground]);
  const webStyle = useMemo(() => [styles.web, ground], [ground]);

  return (
    <View style={[styles.wrap, ground, !ready && styles.hidden]}>
      <WebView
        source={source}
        originWhitelist={ORIGIN_WHITELIST}
        onShouldStartLoadWithRequest={allowRequest}
        onLoadEnd={onReady}
        onError={onReady}
        onHttpError={onReady}
        onRenderProcessGone={onReady}
        onContentProcessDidTerminate={onReady}
        javaScriptEnabled
        domStorageEnabled={false}
        allowFileAccess={false}
        allowUniversalAccessFromFileURLs={false}
        allowFileAccessFromFileURLs={false}
        mixedContentMode="never"
        setSupportMultipleWindows={false}
        overScrollMode="never"
        showsHorizontalScrollIndicator={false}
        androidLayerType="hardware"
        containerStyle={containerStyle}
        style={webStyle}
      />
    </View>
  );
});

const styles = StyleSheet.create({
  wrap: { flex: 1 },
  container: { flex: 1 },
  web: { flex: 1 },
  hidden: { opacity: 0 },
});
