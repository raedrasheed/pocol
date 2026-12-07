package org.pocol.node;

import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/** Stage 4 PR C2: English and Arabic texts for location sharing on Android (owner decision C2 A8; the Windows wallet's
 *  PresenceText.cs keys and texts, generated from it, plus the Android-only keys at the end). The English disclosure is
 *  the engine's DISCLOSURE_EN (prototypes/pocold/src/node/presence/client.rs) byte for byte and the Arabic one the
 *  Windows wallet's, both checked by deploy/standalone/test_android_presence.py; a material change needs a new
 *  disclosure version. No Android types: the host JVM tests use this class unchanged. */
final class PresenceText {
    /** The disclosure version these texts present; consent is sent only for it (and only when the engine asks for it). */
    static final int DISCLOSURE_VERSION = 1;
    /** "en" or "ar": the device language decides at start; the switch on the presence screens changes it for the run. */
    static volatile String lang = "ar".equals(Locale.getDefault().getLanguage()) ? "ar" : "en";
    static boolean arabic() { return "ar".equals(lang); }
    static final String DISCLOSURE_EN = "Share your miner's network country (optional, off unless you turn it on).\n\nIf you turn this on, while mining is switched on, this device connects about every 10 minutes to observers listed in\nPoCol's signed configuration. Each time, an observer sees this account's miner address together with this device's\npublic IP address, which it uses only to determine the country of your internet connection. Observers keep only the\ncountry: no raw IP address is retained in any PoCol presence record. Your DNS resolver also sees the observer names\nthis device looks up.\n\nThe explorer map then counts your miner in that country, even if it is the only miner there. Block winners and mining\nrewards are public on the blockchain, so anyone may be able to work out that your miner address, and the wallet that\nreceives its rewards, is in that country, especially where few miners are located. They could also keep their own\nrecord of when it appears on and disappears from the map.\n\nAbout once a day, while this is on and mining is switched on, this device also downloads PoCol's observer list over\nHTTPS with no account or miner identifier. That web host (and its CDN) sees your IP address and may log it under its\nown retention.\n\nFor each closed UTC day, PoCol permanently publishes blocks and rewards per country for countries with at least 3\ncontributing miners. With the public block winners, these totals can still help link your miner to its country.\n\nThe country is that of your internet connection, which a VPN, proxy or mobile carrier can change. It is not\nnecessarily where you are. No GPS or precise location is ever used.\n\nRefusing, or turning this off later, does not affect mining, rewards, balances or the wallet in any way. You can turn\nit off at any time; your miner then stops being counted on the live map within about one hour. Daily statistics\nalready published, and copies others have made of earlier maps, are not removed.";

    static final String DISCLOSURE_AR = "شارك بلد شبكة جهاز التعدين الخاص بك (اختياري، ومتوقف ما لم تقم بتشغيله).\n\nإذا قمت بتشغيل هذا الخيار، فأثناء تشغيل التعدين يتصل هذا الجهاز كل 10 دقائق تقريبًا بالمراقِبين المدرجين في الإعدادات الموقَّعة لشبكة PoCol. وفي كل مرة يرى المراقِب عنوان المُعدِّن الخاص بهذا الحساب مع عنوان IP العام لهذا الجهاز، ولا يستخدمه إلا لتحديد بلد اتصالك بالإنترنت. لا يحتفظ المراقِبون إلا بالبلد: لا يُحفَظ أي عنوان IP خام في أي سجل حضور لدى PoCol. كما يرى محلِّل أسماء النطاقات (DNS) لديك أسماء المراقِبين التي يبحث عنها هذا الجهاز.\n\nبعد ذلك تحتسب خريطة المستكشف جهاز التعدين الخاص بك في ذلك البلد، حتى لو كان المُعدِّن الوحيد فيه. الفائزون بالكتل ومكافآت التعدين علنيون على سلسلة الكتل، لذا قد يتمكن أي شخص من استنتاج أن عنوان المُعدِّن الخاص بك، والمحفظة التي تتلقى مكافآته، موجودان في ذلك البلد، ولا سيما حيث يوجد عدد قليل من المُعدِّنين. ويمكنهم أيضًا الاحتفاظ بسجلهم الخاص لأوقات ظهوره على الخريطة واختفائه منها.\n\nمرة واحدة يوميًا تقريبًا، أثناء تشغيل هذا الخيار وتشغيل التعدين، يقوم هذا الجهاز أيضًا بتنزيل قائمة مراقِبي PoCol عبر HTTPS دون أي معرِّف للحساب أو للمُعدِّن. ويرى خادم الويب ذاك (وشبكة توصيل المحتوى CDN الخاصة به) عنوان IP الخاص بك، وقد يسجّله وفق سياسة الاحتفاظ الخاصة به.\n\nعن كل يوم مكتمل بالتوقيت العالمي المنسَّق (UTC)، تنشر PoCol بصفة دائمة عدد الكتل والمكافآت لكل بلد، للبلدان التي يساهم فيها 3 مُعدِّنين على الأقل. ومع معرفة الفائزين بالكتل علنًا، قد تظل هذه المجاميع تساعد على ربط جهاز التعدين الخاص بك ببلده.\n\nالبلد هو بلد اتصالك بالإنترنت، والذي قد تغيّره شبكة VPN أو خادم وكيل أو مزوِّد خدمة الهاتف المحمول. وليس بالضرورة المكان الذي توجد فيه. لا يُستخدَم أبدًا نظام GPS أو أي موقع دقيق.\n\nرفض هذا الخيار، أو إيقافه لاحقًا، لا يؤثر بأي شكل على التعدين أو المكافآت أو الأرصدة أو المحفظة. يمكنك إيقافه في أي وقت؛ وعندها يتوقف احتساب جهاز التعدين الخاص بك على الخريطة المباشرة خلال ساعة تقريبًا. أما الإحصاءات اليومية المنشورة بالفعل، والنسخ التي احتفظ بها آخرون من الخرائط السابقة، فلا تُحذَف.";

    /** The disclosure in the current language, as paragraphs (the engine breaks its lines for a terminal; a paragraph's
     *  line breaks are joined here for display only, the words are unchanged). */
    static String[] disclosure() {
        String[] p = (arabic() ? DISCLOSURE_AR : DISCLOSURE_EN).split("\n\n", -1);
        for (int k = 0; k < p.length; k++) p[k] = p[k].replace('\n', ' ');
        return p;
    }
    private static final Map<String, String[]> T = new LinkedHashMap<>();
    static {
        T.put("title", new String[]{"Location sharing", "مشاركة الموقع"});
        T.put("lang", new String[]{"العربية", "English"});
        T.put("intro", new String[]{"Optional: share only your miner's network country with PoCol's observers, while mining is on. Off unless you turn it on.", "اختياري: شارك بلد شبكة جهاز التعدين الخاص بك فقط مع مراقِبي PoCol، أثناء تشغيل التعدين. متوقف ما لم تقم بتشغيله."});
        T.put("saved", new String[]{"Saved choice: ", "الاختيار المحفوظ: "});
        T.put("saved.on", new String[]{"On", "مُفعَّل"});
        T.put("saved.off", new String[]{"Off", "متوقف"});
        T.put("saved.none", new String[]{"Not answered (off)", "لم تتم الإجابة (متوقف)"});
        T.put("effective", new String[]{"Sharing now: ", "المشاركة الآن: "});
        T.put("effective.yes", new String[]{"Yes, the node may check in", "نعم، يمكن للعقدة تسجيل الحضور"});
        T.put("effective.no", new String[]{"No", "لا"});
        T.put("checkin", new String[]{"Check-ins: ", "تسجيلات الحضور: "});
        T.put("checkin.last", new String[]{"last accepted at ", "آخر تسجيل مقبول في "});
        T.put("checkin.none", new String[]{"none accepted yet in this run", "لم يُقبل أي تسجيل بعد في هذه الجلسة"});
        T.put("checkin.note", new String[]{"An open gate alone does not mean your country was shared: only an accepted check-in does.", "البوابة المفتوحة وحدها لا تعني أن بلدك قد شورك: فقط تسجيل الحضور المقبول يعني ذلك."});
        T.put("unavailable", new String[]{"Location sharing is not available in this release. Nothing is shared.", "مشاركة الموقع غير متاحة في هذا الإصدار. لا تتم مشاركة أي شيء."});
        T.put("config", new String[]{"Observer list: ", "قائمة المراقِبين: "});
        T.put("config.adopted", new String[]{"verified, sequence {0}, valid until {1}", "مُتحقَّق منها، التسلسل {0}، صالحة حتى {1}"});
        T.put("config.expired", new String[]{"expired on {1} (sequence {0}); getting a new one", "انتهت صلاحيتها في {1} (التسلسل {0})؛ جارٍ الحصول على قائمة جديدة"});
        T.put("config.bootstrap", new String[]{"the release's built-in list, used only to get a verified one", "القائمة المضمَّنة في الإصدار، تُستخدم فقط للحصول على قائمة مُتحقَّق منها"});
        T.put("config.none", new String[]{"none usable yet", "لا توجد قائمة قابلة للاستخدام بعد"});
        T.put("config.held", new String[]{"Updates from the blockchain wait for a verified download or check-in after this device was offline.", "تنتظر التحديثات القادمة من سلسلة الكتل تنزيلًا أو تسجيل حضور مُتحقَّقًا منه بعد أن كان هذا الجهاز غير متصل."});
        T.put("download", new String[]{"List download: ", "تنزيل القائمة: "});
        T.put("download.idle", new String[]{"idle", "في وضع الخمول"});
        T.put("download.waiting", new String[]{"waiting before the next attempt", "بانتظار المحاولة التالية"});
        T.put("download.downloading", new String[]{"downloading", "جارٍ التنزيل"});
        T.put("download.cancelled", new String[]{"cancelled", "أُلغي"});
        T.put("download.suspended", new String[]{"paused: the download schedule could not be saved, so automatic downloads stop until the app restarts", "متوقف مؤقتًا: تعذّر حفظ جدول التنزيل، لذا تتوقف التنزيلات التلقائية حتى يُعاد تشغيل التطبيق"});
        T.put("r.mining-key-not-armed", new String[]{"Mining is off: nothing is shared or downloaded while mining is off.", "التعدين متوقف: لا تتم مشاركة أو تنزيل أي شيء أثناء توقف التعدين."});
        T.put("r.not-miner-role", new String[]{"This device is wallet only: nothing is shared.", "هذا الجهاز محفظة فقط: لا تتم مشاركة أي شيء."});
        T.put("r.no-consent", new String[]{"Sharing is off.", "المشاركة متوقفة."});
        T.put("r.record-not-eligible", new String[]{"This account is not eligible to mine yet: nothing is shared.", "هذا الحساب غير مؤهل للتعدين بعد: لا تتم مشاركة أي شيء."});
        T.put("r.withdrawn", new String[]{"You turned sharing off in this run.", "لقد أوقفت المشاركة في هذه الجلسة."});
        T.put("r.consent-storage-not-writable", new String[]{"Sharing is paused: the PoCol folder cannot record a later withdrawal (it is read-only or full). Mining and the wallet are not affected.", "المشاركة متوقفة مؤقتًا: لا يستطيع مجلد PoCol تسجيل إيقاف لاحق (للقراءة فقط أو ممتلئ). لا يتأثر التعدين ولا المحفظة."});
        T.put("r.not-synced", new String[]{"Waiting for this node to catch up with the network.", "بانتظار أن تلحق هذه العقدة بالشبكة."});
        T.put("r.checking-in", new String[]{"Checking in with observers.", "جارٍ تسجيل الحضور لدى المراقِبين."});
        T.put("r.starting", new String[]{"Starting.", "جارٍ البدء."});
        T.put("r.bootstrap", new String[]{"Getting a verified observer list.", "جارٍ الحصول على قائمة مراقِبين مُتحقَّق منها."});
        T.put("r.expired", new String[]{"The observer list expired; getting a new one.", "انتهت صلاحية قائمة المراقِبين؛ جارٍ الحصول على قائمة جديدة."});
        T.put("r.expired-path-ended", new String[]{"Waiting for a new observer list.", "بانتظار قائمة مراقِبين جديدة."});
        T.put("r.other", new String[]{"No usable observer list yet.", "لا توجد قائمة مراقِبين قابلة للاستخدام بعد."});
        T.put("r.failed", new String[]{"Location sharing stopped after an internal error. Mining and the wallet are not affected.", "توقفت مشاركة الموقع بعد خطأ داخلي. لا يتأثر التعدين ولا المحفظة."});
        T.put("incoming.not-private", new String[]{"The download folder is not private to your account, so downloaded lists are not read.", "مجلد التنزيل ليس خاصًا بحسابك، لذا لا تُقرأ القوائم التي يتم تنزيلها."});
        T.put("incoming.cannot-create", new String[]{"The download folder could not be created, so downloaded lists are not read.", "تعذّر إنشاء مجلد التنزيل، لذا لا تُقرأ القوائم التي يتم تنزيلها."});
        T.put("turn-on", new String[]{"Turn on sharing…", "تشغيل المشاركة…"});
        T.put("turn-off", new String[]{"Turn off sharing", "إيقاف المشاركة"});
        T.put("show", new String[]{"Read the disclosure", "قراءة الإفصاح"});
        T.put("import", new String[]{"Import observer list…", "استيراد قائمة المراقِبين…"});
        T.put("import.when", new String[]{"Import works only while sharing is active (mining on, sharing on, account eligible).", "يعمل الاستيراد فقط أثناء تفعيل المشاركة (التعدين مُشغَّل، والمشاركة مُفعَّلة، والحساب مؤهل)."});
        T.put("version", new String[]{"This app presents disclosure version {0}, but the node asks for version {1}. Update the app to answer; sharing stays off.", "يعرض هذا التطبيق الإصدار {0} من الإفصاح، لكن العقدة تطلب الإصدار {1}. حدِّث التطبيق للإجابة؛ تبقى المشاركة متوقفة."});
        T.put("ask.title", new String[]{"Share your miner's network country?", "هل تريد مشاركة بلد شبكة جهاز التعدين الخاص بك؟"});
        T.put("ask.share", new String[]{"Share my country", "مشاركة بلدي"});
        T.put("ask.dont", new String[]{"Don't share", "عدم المشاركة"});
        T.put("ask.later", new String[]{"Decide later", "القرار لاحقًا"});
        T.put("ask.cancel", new String[]{"Cancel", "إلغاء"});
        T.put("ask.none", new String[]{"Nothing is selected for you. Closing this window keeps sharing off.", "لم يتم اختيار أي شيء نيابةً عنك. إغلاق هذه النافذة يُبقي المشاركة متوقفة."});
        T.put("ask.role", new String[]{"Choose Share or Don't share to finish switching to Wallet and miner. Cancel or close this window to keep this device wallet only.", "اختر المشاركة أو عدم المشاركة لإكمال التحويل إلى محفظة ومُعدِّن. ألغِ أو أغلق هذه النافذة لإبقاء هذا الجهاز محفظة فقط."});
        T.put("ask.startup", new String[]{"This version of PoCol can share your miner's network country. It stays off until you answer.", "يمكن لهذا الإصدار من PoCol مشاركة بلد شبكة جهاز التعدين الخاص بك. تبقى المشاركة متوقفة حتى تجيب."});
        T.put("ask.renew", new String[]{"The disclosure changed since you agreed. Sharing is off until you answer again.", "تغيّر الإفصاح منذ موافقتك. المشاركة متوقفة حتى تجيب مرة أخرى."});
        T.put("on.saved", new String[]{"Location sharing is on. It runs only while mining is on.", "مشاركة الموقع مُفعَّلة. تعمل فقط أثناء تشغيل التعدين."});
        T.put("on.failed", new String[]{"Location sharing stays off: the choice could not be saved. ", "تبقى مشاركة الموقع متوقفة: تعذّر حفظ الاختيار. "});
        T.put("off.saved", new String[]{"Location sharing is off, and the choice is saved.", "مشاركة الموقع متوقفة، وتم حفظ الاختيار."});
        T.put("off.partly", new String[]{"Location sharing is off. Only part of the choice could be saved, but what was saved keeps sharing off after a restart.", "مشاركة الموقع متوقفة. تعذّر حفظ جزء من الاختيار فقط، لكن ما تم حفظه يُبقي المشاركة متوقفة بعد إعادة التشغيل."});
        T.put("off.unconfirmed", new String[]{"Location sharing is off now, and this app keeps it off until it restarts. The choice was written, but the device could not confirm that it reached storage: if the device crashes or loses power first, it could be lost. After a restart, check that sharing is off, and turn it off again if needed.", "مشاركة الموقع متوقفة الآن، ويُبقيها هذا التطبيق متوقفة حتى إعادة تشغيله. تمت كتابة الاختيار، لكن الجهاز لم يتمكن من التأكد من وصوله إلى وحدة التخزين: إذا تعطّل الجهاز أو انقطعت الكهرباء أولًا فقد يضيع. بعد إعادة التشغيل، تحقّق من أن المشاركة متوقفة، وأوقفها مرة أخرى إذا لزم الأمر."});
        T.put("off.not-saved", new String[]{"Location sharing is off for this run only. The choice could not be saved anywhere, so after a restart sharing could resume if the PoCol folder can be written by then. Fix the folder's permissions, then turn sharing off again. Mining and the wallet are not affected.", "مشاركة الموقع متوقفة لهذه الجلسة فقط. تعذّر حفظ الاختيار في أي مكان، لذا قد تُستأنف المشاركة بعد إعادة التشغيل إذا أصبحت الكتابة في مجلد PoCol ممكنة حينها. أصلِح أذونات المجلد، ثم أوقف المشاركة مرة أخرى. لا يتأثر التعدين ولا المحفظة."});
        T.put("off.unknown", new String[]{"The node did not confirm how the choice was saved. Sharing is off for this run; check it after a restart.", "لم تؤكد العقدة كيفية حفظ الاختيار. المشاركة متوقفة لهذه الجلسة؛ تحقّق منها بعد إعادة التشغيل."});
        T.put("off.recorded", new String[]{"A withdrawal is recorded on this device.", "تم تسجيل الإيقاف على هذا الجهاز."});
        T.put("review.title", new String[]{"Review observer list import", "مراجعة استيراد قائمة المراقِبين"});
        T.put("review.file", new String[]{"File: ", "الملف: "});
        T.put("review.size", new String[]{"Size: {0} bytes", "الحجم: {0} بايت"});
        T.put("review.sha", new String[]{"SHA-256 of the exact bytes that will be submitted:", "بصمة SHA-256 للبايتات نفسها التي سيتم إرسالها:"});
        T.put("review.unverified", new String[]{"NOT VERIFIED — what the file itself claims:", "غير مُتحقَّق منه — ما يدّعيه الملف نفسه:"});
        T.put("review.claims", new String[]{"sequence {0} · issued {1} · valid until {2}", "التسلسل {0} · صدر في {1} · صالح حتى {2}"});
        T.put("review.noclaims", new String[]{"the file shows no readable sequence or dates", "لا يُظهر الملف تسلسلًا أو تواريخ قابلة للقراءة"});
        T.put("review.how", new String[]{"The node checks the signatures, root keys and their rotation, the network, the sequence, the expiry and the revocations before using it. While the node waits for a verified update after being offline, it refuses imports: the administrator's procedure is the only way then. Importing does not turn sharing on.", "تتحقق العقدة من التواقيع والمفاتيح الجذرية وتدويرها والشبكة والتسلسل وانتهاء الصلاحية والإلغاءات قبل استخدامها. أثناء انتظار العقدة تحديثًا مُتحقَّقًا منه بعد انقطاعها، ترفض عمليات الاستيراد: إجراء المسؤول هو الطريقة الوحيدة حينها. الاستيراد لا يُشغِّل المشاركة."});
        T.put("review.apply", new String[]{"Submit for verification", "إرسال للتحقق"});
        T.put("import.big", new String[]{"This file is larger than 65,536 bytes and cannot be an observer list.", "هذا الملف أكبر من 65,536 بايت ولا يمكن أن يكون قائمة مراقِبين."});
        T.put("import.sent", new String[]{"Submitted for verification (SHA-256 {0}). The node decides.", "أُرسل للتحقق (SHA-256 ‏{0}). العقدة هي التي تقرر."});
        T.put("import.notsent", new String[]{"Not submitted: ", "لم يُرسل: "});
        T.put("import.adopted", new String[]{"Imported and verified by the node: observer list sequence {0}.", "تم الاستيراد وتحققت منه العقدة: قائمة المراقِبين بالتسلسل {0}."});
        T.put("import.held", new String[]{"Refused: the node is waiting for a verified update after being offline. Only the administrator's procedure (pocold presence-import --end-hold) can be used now. Nothing changed.", "مرفوض: العقدة بانتظار تحديث مُتحقَّق منه بعد انقطاعها. يمكن الآن استخدام إجراء المسؤول فقط (pocold presence-import --end-hold). لم يتغير شيء."});
        T.put("import.refused", new String[]{"Refused by the node's verification ({0}). Nothing changed.", "رفضه تحقق العقدة ({0}). لم يتغير شيء."});
        T.put("never", new String[]{"Location, IP addresses, observer addresses, tickets and keys are never shown here.", "لا تُعرض هنا أبدًا المواقع أو عناوين IP أو عناوين المراقِبين أو التذاكر أو المفاتيح."});
        T.put("download.restricted", new String[]{"paused while Battery Saver, Data Saver or Doze limits background data; it resumes on its own", "متوقف مؤقتًا أثناء تقييد البيانات في الخلفية بواسطة موفّر البطارية أو موفّر البيانات أو وضع الغفوة؛ يُستأنف تلقائيًا"});
        T.put("import.busy", new String[]{"Another observer list is still being submitted.", "لا تزال قائمة مراقِبين أخرى قيد الإرسال."});
        T.put("import.unreadable", new String[]{"The file could not be read.", "تعذّرت قراءة الملف."});
        T.put("restarted", new String[]{"The wallet engine restarted before it answered. Check the result before trying again.", "أُعيد تشغيل محرك المحفظة قبل أن يجيب. تحقّق من النتيجة قبل المحاولة مرة أخرى."});
        T.put("off.superseded", new String[]{"A newer request turned location sharing off before this one ran: sharing stays off.", "أوقف طلبٌ أحدث مشاركة الموقع قبل تنفيذ هذا الطلب: تبقى المشاركة متوقفة."});
        T.put("offline", new String[]{"Connect your wallet first.", "اتصل بمحفظتك أولًا."});
    }
    static String s(String key) { String[] v = T.get(key); return v == null ? key : v[arabic() ? 1 : 0]; }
    /** C#-style {0} {1} placeholders, invariant digits in both languages. */
    static String f(String key, Object... a) {
        String t = s(key);
        for (int k = 0; k < a.length; k++) t = t.replace("{" + k + "}", String.valueOf(a[k]));
        return t;
    }
    /** Every key with its English and Arabic text (tests). */
    static Map<String, String[]> all() { return Collections.unmodifiableMap(T); }
    /** A UTC date and time for display (ASCII digits in both languages). */
    static String when(long unix) {
        java.text.SimpleDateFormat f = new java.text.SimpleDateFormat("yyyy-MM-dd HH:mm 'UTC'", Locale.ROOT);
        f.setTimeZone(java.util.TimeZone.getTimeZone("UTC"));
        return f.format(new java.util.Date(unix * 1000L));
    }
    private PresenceText() {}
}
