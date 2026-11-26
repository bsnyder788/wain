/**
 * Where the app is running. The iOS and Android apps are this same web app
 * inside a native shell (Capacitor), and a few things differ there: how the
 * server is reached, how a session is kept, and how credits may be sold.
 */
import { Capacitor } from '@capacitor/core';

/** True inside the iOS or Android app; false in a browser. */
export const native = Capacitor.isNativePlatform();
