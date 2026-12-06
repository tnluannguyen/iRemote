# ==================== R8 FULL MODE HARDENING & OBFUSCATION ====================
-repackageclasses 'o'
-allowaccessmodification
-overloadaggressively
-optimizationpasses 5

# Strip all debug/verbose/info/warn/error logs in release APK so zero telemetry leaks to logcat
-assumenosideeffects class android.util.Log {
    public static boolean isLoggable(java.lang.String, int);
    public static int v(...);
    public static int d(...);
    public static int i(...);
    public static int w(...);
    public static int e(...);
    public static int wtf(...);
}

# Preserve exact JNI bridge class & native method names bound via RegisterNatives in JNI_OnLoad
-keep class com.iremote.android.core.NativeCore {
    native <methods>;
}

# Preserve StreamEventListener callback methods invoked from native Rust/C threads
-keep interface com.iremote.android.core.StreamEventListener {
    public int onVideoSetup(int, int, int, int);
    public int onVideoFrame(java.nio.ByteBuffer, int, int, long, int);
    public void onVideoCleanup();
    public void onAudioInit(int, int, int);
    public void onAudioPcm(short[], int);
    public void onAudioCleanup();
    public void onStreamEvent(java.lang.String, int, java.lang.String);
    public void onRumble(int, int, int);
}
-keepclassmembers class * implements com.iremote.android.core.StreamEventListener {
    public int onVideoSetup(int, int, int, int);
    public int onVideoFrame(java.nio.ByteBuffer, int, int, long, int);
    public void onVideoCleanup();
    public void onAudioInit(int, int, int);
    public void onAudioPcm(short[], int);
    public void onAudioCleanup();
    public void onStreamEvent(java.lang.String, int, java.lang.String);
    public void onRumble(int, int, int);
}

# Strip Kotlin parameter-name null checks so original parameter identifiers never leak in decompiled DEX
-assumenosideeffects class kotlin.jvm.internal.Intrinsics {
    public static void checkNotNullParameter(java.lang.Object, java.lang.String);
    public static void checkNotNullExpressionValue(java.lang.Object, java.lang.String);
    public static void checkParameterIsNotNull(java.lang.Object, java.lang.String);
    public static void checkExpressionValueIsNotNull(java.lang.Object, java.lang.String);
}

# Strip source file names and line numbers from stack traces in release
-renamesourcefileattribute iR
-keepattributes !SourceFile,!LineNumberTable,!LocalVariableTable,!LocalVariableTypeTable
