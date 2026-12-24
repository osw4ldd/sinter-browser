//! The [`Intl.RelativeTimeFormat`][spec] object, over ICU4X's experimental formatter.
//!
//! [spec]: https://tc39.es/ecma402/#relativetimeformat-objects

use boa_gc::{Finalize, Trace};
use fixed_decimal::{Decimal, FloatPrecision, SignedRoundingMode, UnsignedRoundingMode};
use icu_decimal::{DecimalFormatterPreferences, provider::DecimalSymbolsV1};
use icu_experimental::relativetime::{
    RelativeTimeFormatter, RelativeTimeFormatterOptions, RelativeTimeFormatterPreferences,
    options::Numeric,
};
use icu_locale::Locale;
use writeable::Writeable;

use super::{
    NumberFormat, Service, get_kv_from_pref,
    locale::{canonicalize_locale_list, filter_locales, resolve_locale},
    options::{IntlOptions, coerce_options_to_object},
    parts::{TypedPart, join, push, to_array},
};
use crate::{
    Context, JsArgs, JsData, JsNativeError, JsResult, JsString, JsSymbol, JsValue,
    builtins::{
        BuiltInBuilder, BuiltInConstructor, BuiltInObject, IntrinsicObject, options::get_option,
    },
    context::intrinsics::{Intrinsics, StandardConstructor, StandardConstructors},
    js_error, js_string,
    object::{JsObject, ObjectInitializer, internal_methods::get_prototype_from_constructor},
    property::Attribute,
    realm::Realm,
};

/// JavaScript `Intl.RelativeTimeFormat` object.
#[derive(Debug, Trace, Finalize, JsData)]
#[boa_gc(unsafe_empty_trace)] // Safety: No traceable types
pub(crate) struct RelativeTimeFormat {
    locale: Locale,
    /// Writes the number, to tell its parts apart in the text.
    numbers: NumberFormat,
    style: &'static str,
    numeric: Numeric,
}

impl Service for RelativeTimeFormat {
    type LangMarker = DecimalSymbolsV1;

    type Preferences = DecimalFormatterPreferences;
}

impl IntrinsicObject for RelativeTimeFormat {
    fn init(realm: &Realm) {
        BuiltInBuilder::from_standard_constructor::<Self>(realm)
            .static_method(
                Self::supported_locales_of,
                js_string!("supportedLocalesOf"),
                1,
            )
            .property(
                JsSymbol::to_string_tag(),
                js_string!("Intl.RelativeTimeFormat"),
                Attribute::CONFIGURABLE,
            )
            .method(Self::format, js_string!("format"), 2)
            .method(Self::format_to_parts, js_string!("formatToParts"), 2)
            .method(Self::resolved_options, js_string!("resolvedOptions"), 0)
            .build();
    }

    fn get(intrinsics: &Intrinsics) -> JsObject {
        Self::STANDARD_CONSTRUCTOR(intrinsics.constructors()).constructor()
    }
}

impl BuiltInObject for RelativeTimeFormat {
    const NAME: JsString = js_string!("RelativeTimeFormat");
}

impl BuiltInConstructor for RelativeTimeFormat {
    const CONSTRUCTOR_ARGUMENTS: usize = 0;
    const PROTOTYPE_STORAGE_SLOTS: usize = 4;
    const CONSTRUCTOR_STORAGE_SLOTS: usize = 1;

    const STANDARD_CONSTRUCTOR: fn(&StandardConstructors) -> &StandardConstructor =
        StandardConstructors::relative_time_format;

    fn constructor(
        new_target: &JsValue,
        args: &[JsValue],
        context: &mut Context,
    ) -> JsResult<JsValue> {
        if new_target.is_undefined() {
            return Err(js_error!(TypeError: "`Intl.RelativeTimeFormat` needs `new`"));
        }
        let prototype = get_prototype_from_constructor(
            new_target,
            StandardConstructors::relative_time_format,
            context,
        )?;
        let requested = canonicalize_locale_list(args.get_or_undefined(0), context)?;
        let options = coerce_options_to_object(args.get_or_undefined(1), context)?;
        let matcher =
            get_option(&options, js_string!("localeMatcher"), context)?.unwrap_or_default();
        let mut preferences = DecimalFormatterPreferences::default();
        preferences.numbering_system =
            get_option(&options, js_string!("numberingSystem"), context)?;
        let mut intl_options = IntlOptions {
            matcher,
            preferences,
        };
        let locale = resolve_locale::<Self>(requested, &mut intl_options, context.intl_provider())?;

        let text = |name: JsString, context: &mut Context| -> JsResult<Option<String>> {
            let value = options.get(name, context)?;
            if value.is_undefined() {
                return Ok(None);
            }
            Ok(Some(value.to_string(context)?.to_std_string_escaped()))
        };
        let style = match text(js_string!("style"), context)?.as_deref() {
            None | Some("long") => "long",
            Some("short") => "short",
            Some("narrow") => "narrow",
            Some(_) => return Err(js_error!(RangeError: "unknown style")),
        };
        let numeric = match text(js_string!("numeric"), context)?.as_deref() {
            None | Some("always") => Numeric::Always,
            Some("auto") => Numeric::Auto,
            Some(_) => return Err(js_error!(RangeError: "unknown numeric option")),
        };
        let mut number_locale = locale.clone();
        if let Some((key, value)) = intl_options
            .preferences
            .numbering_system
            .as_ref()
            .and_then(get_kv_from_pref)
        {
            number_locale.extensions.unicode.keywords.set(key, value);
        }
        let numbers = NumberFormat::new(
            &js_string!(number_locale.to_string()).into(),
            &JsValue::undefined(),
            context,
        )?;

        Ok(JsObject::from_proto_and_data_with_shared_shape(
            context.root_shape(),
            prototype,
            Self {
                locale,
                numbers,
                style,
                numeric,
            },
        )
        .into())
    }
}

impl RelativeTimeFormat {
    fn supported_locales_of(
        _: &JsValue,
        args: &[JsValue],
        context: &mut Context,
    ) -> JsResult<JsValue> {
        let requested = canonicalize_locale_list(args.get_or_undefined(0), context)?;
        filter_locales::<Self>(requested, args.get_or_undefined(1), context).map(JsValue::from)
    }

    /// The parts of the text for `value` and `unit`, and the singular name of the unit.
    fn parts(
        this: &JsValue,
        args: &[JsValue],
        context: &mut Context,
    ) -> JsResult<(Vec<TypedPart>, &'static str)> {
        let object = this.as_object();
        if object.as_ref().is_none_or(|o| !o.is::<Self>()) {
            return Err(js_error!(TypeError: "not an `Intl.RelativeTimeFormat` object"));
        }
        let value = args.get_or_undefined(0).to_number(context)?;
        let unit = args
            .get_or_undefined(1)
            .to_string(context)?
            .to_std_string_escaped();
        if !value.is_finite() {
            return Err(js_error!(RangeError: "the value must be finite"));
        }
        let lf = object
            .as_ref()
            .and_then(|o| o.downcast_ref::<Self>())
            .ok_or_else(|| JsNativeError::typ().with_message("object is in use"))?;

        macro_rules! formatter {
            ($long:ident, $short:ident, $narrow:ident) => {{
                let new = match lf.style {
                    "short" => RelativeTimeFormatter::$short,
                    "narrow" => RelativeTimeFormatter::$narrow,
                    _ => RelativeTimeFormatter::$long,
                };
                let mut options = RelativeTimeFormatterOptions::default();
                options.numeric = lf.numeric;
                new(RelativeTimeFormatterPreferences::from(&lf.locale), options)
            }};
        }
        let (unit, formatter) = match unit.strip_suffix('s').unwrap_or(&unit) {
            "second" => (
                "second",
                formatter!(
                    try_new_long_second,
                    try_new_short_second,
                    try_new_narrow_second
                ),
            ),
            "minute" => (
                "minute",
                formatter!(
                    try_new_long_minute,
                    try_new_short_minute,
                    try_new_narrow_minute
                ),
            ),
            "hour" => (
                "hour",
                formatter!(try_new_long_hour, try_new_short_hour, try_new_narrow_hour),
            ),
            "day" => (
                "day",
                formatter!(try_new_long_day, try_new_short_day, try_new_narrow_day),
            ),
            "week" => (
                "week",
                formatter!(try_new_long_week, try_new_short_week, try_new_narrow_week),
            ),
            "month" => (
                "month",
                formatter!(
                    try_new_long_month,
                    try_new_short_month,
                    try_new_narrow_month
                ),
            ),
            "quarter" => (
                "quarter",
                formatter!(
                    try_new_long_quarter,
                    try_new_short_quarter,
                    try_new_narrow_quarter
                ),
            ),
            "year" => (
                "year",
                formatter!(try_new_long_year, try_new_short_year, try_new_narrow_year),
            ),
            _ => return Err(js_error!(RangeError: "unknown unit")),
        };
        let formatter = formatter.map_err(|e| JsNativeError::typ().with_message(e.to_string()))?;

        // ICU4X does not annotate the number in the text, so it is found there.
        let number = lf.numbers.format_f64(value.abs())?;
        let mut value = Decimal::try_from_f64(value, FloatPrecision::RoundTrip)
            .map_err(|e| JsNativeError::range().with_message(e.to_string()))?;
        // The number is written as `Intl.NumberFormat` does by default.
        value.round_with_mode(
            -3,
            SignedRoundingMode::Unsigned(UnsignedRoundingMode::HalfExpand),
        );
        value.absolute.trim_end();
        let text = formatter.format(value).write_to_string().into_owned();

        let mut parts = Vec::new();
        match text.split_once(&join(&number)) {
            Some((before, after)) => {
                push(&mut parts, "literal", before);
                parts.extend(number);
                push(&mut parts, "literal", after);
            }
            None => push(&mut parts, "literal", &text),
        }
        Ok((parts, unit))
    }

    fn format(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        let (parts, _) = Self::parts(this, args, context)?;
        Ok(js_string!(join(&parts)).into())
    }

    fn format_to_parts(
        this: &JsValue,
        args: &[JsValue],
        context: &mut Context,
    ) -> JsResult<JsValue> {
        let (parts, unit) = Self::parts(this, args, context)?;
        let parts = parts
            .into_iter()
            .map(|part| {
                let unit = (part.0 != "literal").then_some(unit);
                (part, unit)
            })
            .collect();
        to_array(parts, context)
    }

    fn resolved_options(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        let object = this.as_object();
        let format = object
            .as_ref()
            .and_then(|o| o.downcast_ref::<Self>())
            .ok_or_else(|| {
                JsNativeError::typ().with_message("not an `Intl.RelativeTimeFormat` object")
            })?;
        let numeric = if format.numeric == Numeric::Auto {
            "auto"
        } else {
            "always"
        };
        let mut options = ObjectInitializer::new(context);
        for (name, value) in [
            ("locale", format.locale.to_string()),
            ("style", format.style.to_owned()),
            ("numeric", numeric.to_owned()),
            (
                "numberingSystem",
                format.numbers.numbering_system.as_str().to_owned(),
            ),
        ] {
            options.property(js_string!(name), js_string!(value), Attribute::all());
        }
        Ok(options.build().into())
    }
}
