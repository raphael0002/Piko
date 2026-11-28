# ML Kit discovers its component registrar through manifest metadata. With R8
# optimizing this registry, the code scanner receives a null SharedPrefManager
# and crashes synchronously in GmsBarcodeScanning.getClient().
-keep class com.google.firebase.components.** { *; }
-keep class com.google.mlkit.common.** { *; }
