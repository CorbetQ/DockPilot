//! Android instantiates services and callbacks from DEX. Build only the Android
//! adapters here on the host. The implementations live in app/src/android/.
use ristretto_classfile::{
    ClassAccessFlags as Class, ClassFile, ConstantPool, JAVA_8, Method, MethodAccessFlags as Flags,
    Result,
    attributes::{Attribute, Instruction::*},
};

#[derive(Clone, Copy)]
enum Adapter {
    Service,
    Biometric,
    Router,
}

impl Adapter {
    fn name(self) -> &'static str {
        match self {
            Self::Service => "MonitorService",
            Self::Router => "LocalActivity",
            Self::Biometric => "BiometricCallback",
        }
    }

    fn superclass(self) -> &'static str {
        match self {
            Self::Router => "android/app/Activity",
            Self::Service => "android/app/Service",
            Self::Biometric => "android/hardware/biometrics/BiometricPrompt$AuthenticationCallback",
        }
    }
}

fn adapter_class(adapter: Adapter) -> Result<Vec<u8>> {
    let mut pool = ConstantPool::default();
    let this_class = pool.add_class(format!("com/corbetq/dockpilot/{}", adapter.name()))?;
    let super_class = pool.add_class(adapter.superclass())?;
    let system = pool.add_class("java/lang/System")?;
    let library = pool.add_string("dockpilot")?;
    let load = pool.add_method_ref(system, "loadLibrary", "(Ljava/lang/String;)V")?;
    let init = pool.add_method_ref(super_class, "<init>", "()V")?;
    let code_name = pool.add_utf8("Code")?;

    let native = Flags::PUBLIC | Flags::NATIVE;
    let mut interfaces = Vec::new();
    let mut declarations = vec![
        (
            Flags::STATIC,
            "<clinit>",
            "()V",
            0,
            vec![Ldc_w(library), Invokestatic(load), Return],
        ),
        (
            Flags::PUBLIC,
            "<init>",
            "()V",
            1,
            vec![Aload_0, Invokespecial(init), Return],
        ),
    ];
    match adapter {
        Adapter::Router => {
            let create = pool.add_method_ref(super_class, "onCreate", "(Landroid/os/Bundle;)V")?;
            let route = pool.add_method_ref(this_class, "route", "(Landroid/os/Bundle;)V")?;
            declarations.extend([
                (
                    Flags::PUBLIC,
                    "onCreate",
                    "(Landroid/os/Bundle;)V",
                    2,
                    vec![
                        Aload_0,
                        Aload_1,
                        Invokespecial(create),
                        Aload_0,
                        Aload_1,
                        Invokespecial(route),
                        Return,
                    ],
                ),
                (
                    Flags::PRIVATE | Flags::NATIVE,
                    "route",
                    "(Landroid/os/Bundle;)V",
                    0,
                    vec![],
                ),
                (
                    native,
                    "onActivityResult",
                    "(IILandroid/content/Intent;)V",
                    0,
                    vec![],
                ),
            ]);
        }
        Adapter::Service => {
            let stopped = pool.add_method_ref(this_class, "stopped", "()V")?;
            let destroy = pool.add_method_ref(super_class, "onDestroy", "()V")?;
            declarations.extend([
                // This is a started service. It never accepts Binder clients.
                (
                    Flags::PUBLIC,
                    "onBind",
                    "(Landroid/content/Intent;)Landroid/os/IBinder;",
                    2,
                    vec![Aconst_null, Areturn],
                ),
                (
                    native,
                    "onStartCommand",
                    "(Landroid/content/Intent;II)I",
                    0,
                    vec![],
                ),
                (Flags::PRIVATE | Flags::NATIVE, "stopped", "()V", 0, vec![]),
                // Notify the Rust worker before invoking Service.onDestroy().
                (
                    Flags::PUBLIC,
                    "onDestroy",
                    "()V",
                    1,
                    vec![
                        Aload_0,
                        Invokespecial(stopped),
                        Aload_0,
                        Invokespecial(destroy),
                        Return,
                    ],
                ),
            ]);
        }
        Adapter::Biometric => {
            // Use one object for both the prompt and its negative button. The
            // native code checks its identity before accepting any callback.
            interfaces.push(pool.add_class("android/content/DialogInterface$OnClickListener")?);
            declarations.extend([
                (
                    native,
                    "onAuthenticationSucceeded",
                    "(Landroid/hardware/biometrics/BiometricPrompt$AuthenticationResult;)V",
                    0,
                    vec![],
                ),
                (
                    native,
                    "onAuthenticationError",
                    "(ILjava/lang/CharSequence;)V",
                    0,
                    vec![],
                ),
                (
                    native,
                    "onClick",
                    "(Landroid/content/DialogInterface;I)V",
                    0,
                    vec![],
                ),
            ]);
        }
    }

    let mut methods = Vec::new();
    for (flags, name, descriptor, locals, code) in declarations {
        let attributes = if flags.contains(Flags::NATIVE) {
            Vec::new()
        } else {
            vec![Attribute::Code {
                name_index: code_name,
                max_stack: 2,
                max_locals: locals,
                code,
                exception_table: Vec::new(),
                attributes: Vec::new(),
            }]
        };
        methods.push(Method {
            access_flags: flags,
            name_index: pool.add_utf8(name)?,
            descriptor_index: pool.add_utf8(descriptor)?,
            attributes,
        });
    }

    let class = ClassFile {
        version: JAVA_8,
        access_flags: Class::PUBLIC | Class::FINAL | Class::SUPER,
        constant_pool: pool,
        this_class,
        super_class,
        interfaces,
        methods,
        ..Default::default()
    };
    class.verify()?;
    let mut bytes = Vec::new();
    class.to_bytes(&mut bytes)?;
    Ok(bytes)
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args_os()
        .nth(1)
        .ok_or("Dossier de destination manquant.")?;
    let dir = std::path::Path::new(&dir);
    std::fs::create_dir_all(dir)?;
    for adapter in [Adapter::Service, Adapter::Biometric, Adapter::Router] {
        let path = dir.join(format!("{}.class", adapter.name()));
        std::fs::write(path, adapter_class(adapter)?)?;
    }
    Ok(())
}

#[cfg(test)]
fn verify(adapter: Adapter, expected: &[(&str, &str)]) -> Result<ClassFile<'static>> {
    let class = ClassFile::from_bytes(&adapter_class(adapter)?)?;
    class.verify()?;
    let pool = &class.constant_pool;
    let mut natives = Vec::new();
    for method in &class.methods {
        let native = method.access_flags.contains(Flags::NATIVE);
        assert_eq!(native, method.attributes.is_empty());
        if native {
            natives.push((
                pool.try_get_utf8(method.name_index)?.to_string(),
                pool.try_get_utf8(method.descriptor_index)?.to_string(),
            ));
        }
    }
    let names: Vec<_> = natives
        .iter()
        .map(|(name, descriptor)| (name.as_str(), descriptor.as_str()))
        .collect();
    assert_eq!(names, expected);
    Ok(class)
}

#[test]
fn service_matches_android_and_jni_signatures() -> Result<()> {
    let class = verify(
        Adapter::Service,
        &[
            ("onStartCommand", "(Landroid/content/Intent;II)I"),
            ("stopped", "()V"),
        ],
    )?;
    assert_eq!(class.class_name()?, "com/corbetq/dockpilot/MonitorService");
    assert_eq!(
        class.constant_pool.try_get_class(class.super_class)?,
        "android/app/Service"
    );
    Ok(())
}

#[test]
fn biometric_callback_and_dialog_listener_match_sdk() -> Result<()> {
    let class = verify(
        Adapter::Biometric,
        &[
            (
                "onAuthenticationSucceeded",
                "(Landroid/hardware/biometrics/BiometricPrompt$AuthenticationResult;)V",
            ),
            ("onAuthenticationError", "(ILjava/lang/CharSequence;)V"),
            ("onClick", "(Landroid/content/DialogInterface;I)V"),
        ],
    )?;
    let pool = &class.constant_pool;
    assert_eq!(
        class.class_name()?,
        "com/corbetq/dockpilot/BiometricCallback"
    );
    assert_eq!(
        pool.try_get_class(class.super_class)?,
        "android/hardware/biometrics/BiometricPrompt$AuthenticationCallback"
    );
    assert_eq!(class.interfaces.len(), 1);
    assert_eq!(
        pool.try_get_class(class.interfaces[0])?,
        "android/content/DialogInterface$OnClickListener"
    );
    Ok(())
}

#[test]
fn local_activity_jni_signatures() -> Result<()> {
    let class = verify(
        Adapter::Router,
        &[
            ("route", "(Landroid/os/Bundle;)V"),
            ("onActivityResult", "(IILandroid/content/Intent;)V"),
        ],
    )?;
    assert_eq!(class.class_name()?, "com/corbetq/dockpilot/LocalActivity");
    Ok(())
}
