using System;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Reflection;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace SpotliteSetup
{
    internal static class Program
    {
        private const string LogFileName = "SpotliteSetup.log";
        private const string WizardFileName = "installer-wizard.ps1";
        private const string ReleaseFileName = "install-release.ps1";
        private const string UninstallFileName = "uninstall.ps1";
        private const string UninstallCmdFileName = "Desinstalar Spotlite.cmd";
        private const string UninstallerWizardFileName = "uninstaller-wizard.ps1";
        private const string LogoFileName = "spotlite.png";

        private static bool Quiet()
        {
            return Environment.GetEnvironmentVariable("SPOTLITE_SETUP_QUIET") == "1";
        }

        // El registro se escribe siempre en UTF-8; si no se puede escribir, no debe impedir el diagnóstico.
        private static void WriteLog(string message)
        {
            try
            {
                string logPath = Path.Combine(Path.GetTempPath(), LogFileName);
                string line = DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss") + " " + message + Environment.NewLine;
                File.AppendAllText(logPath, line, new UTF8Encoding(false));
            }
            catch (Exception)
            {
                // El registro es un apoyo de diagnóstico: un fallo al escribirlo no debe cambiar el resultado.
            }
        }

        private static void ReportError(string message, string detail, MessageBoxIcon icon)
        {
            StringBuilder logText = new StringBuilder();
            logText.Append("ERROR: ").Append(message);
            if (!string.IsNullOrEmpty(detail))
            {
                logText.Append(Environment.NewLine).Append(detail);
            }
            WriteLog(logText.ToString());

            if (Quiet())
            {
                return;
            }
            string text = message;
            if (!string.IsNullOrEmpty(detail))
            {
                text += Environment.NewLine + Environment.NewLine + Truncate(detail, 1200);
            }
            MessageBox.Show(text, "Instalador de Spotlite", MessageBoxButtons.OK, icon);
        }

        private static void ReportError(string message, MessageBoxIcon icon)
        {
            ReportError(message, null, icon);
        }

        [STAThread]
        private static int Main(string[] args)
        {
            // baseDir siempre sin separador final para que el quoting y los argumentos sean predecibles.
            string baseDir = AppDomain.CurrentDomain.BaseDirectory.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            string appExe = Path.Combine(baseDir, "spotlite.exe");
            string cliExe = Path.Combine(baseDir, "spotlite-cli.exe");

            WriteLog("Inicio de SpotliteSetup. Directorio base: " + baseDir + ". Modo silencioso: " + (Quiet() ? "sí" : "no") + ".");

            bool uninstallMode = IsUninstallMode(args);
            string missing = "";
            if (!uninstallMode)
            {
                if (!File.Exists(appExe))
                {
                    missing = "spotlite.exe";
                }
                if (!File.Exists(cliExe))
                {
                    if (missing.Length > 0)
                    {
                        missing += ", ";
                    }
                    missing += "spotlite-cli.exe";
                }
                if (missing.Length > 0)
                {
                    ReportError(
                        "No se encontraron los archivos necesarios junto a SpotliteSetup.exe: " + missing + ".\n\n" +
                        "Descomprime todo el ZIP en una carpeta y ejecuta SpotliteSetup.exe desde ahí.",
                        MessageBoxIcon.Warning);
                    return 1;
                }
            }
            else
            {
                WriteLog("Modo desinstalación detectado: no se requieren spotlite.exe ni spotlite-cli.exe junto al ejecutable.");
            }

            string tempDir = null;
            bool extracted = false;
            try
            {
                string wizardFileName = uninstallMode ? UninstallerWizardFileName : WizardFileName;
                string wizardPath = Path.Combine(baseDir, wizardFileName);
                try
                {
                    if (uninstallMode)
                    {
                        if (!HasAllUninstallFiles(baseDir))
                        {
                            WriteLog("Faltan scripts de desinstalación junto al ejecutable; se extraen los recursos embebidos en una carpeta temporal limpia.");
                            tempDir = Path.Combine(Path.GetTempPath(), "spotlite-uninstall-" + Guid.NewGuid().ToString("N"));
                            Directory.CreateDirectory(tempDir);
                            extracted = true;

                            Extract("uninstaller-wizard.ps1", UninstallerWizardFileName, tempDir);
                            Extract("uninstall.ps1", UninstallFileName, tempDir);
                            Extract("spotlite.png", LogoFileName, tempDir);

                            wizardPath = Path.Combine(tempDir, UninstallerWizardFileName);
                            WriteLog("Asistente de desinstalación extraído en: " + tempDir);
                        }
                        else
                        {
                            WriteLog("Se usarán los scripts de desinstalación que acompañan al ejecutable: " + baseDir);
                        }

                        EnsureReadable(wizardPath, UninstallerWizardFileName);
                    }
                    else
                    {
                        // Se comprueban individualmente los seis archivos: si falta cualquiera, se extrae el conjunto completo.
                        if (!HasAllScripts(baseDir))
                        {
                            WriteLog("Faltan scripts junto al ejecutable; se extraen los recursos embebidos en una carpeta temporal.");
                            tempDir = Path.Combine(Path.GetTempPath(), "spotlite-setup-" + Guid.NewGuid().ToString("N"));
                            Directory.CreateDirectory(tempDir);
                            extracted = true;

                            Extract("wizard.ps1", WizardFileName, tempDir);
                            Extract("release.ps1", ReleaseFileName, tempDir);
                            Extract("uninstall.ps1", UninstallFileName, tempDir);
                            Extract("uninstall.cmd", UninstallCmdFileName, tempDir);
                            Extract("uninstaller-wizard.ps1", UninstallerWizardFileName, tempDir);
                            Extract("spotlite.png", LogoFileName, tempDir);

                            wizardPath = Path.Combine(tempDir, WizardFileName);
                            WriteLog("Asistente extraído en: " + tempDir);
                        }
                        else
                        {
                            WriteLog("Se usarán los scripts que acompañan al ejecutable: " + baseDir);
                        }

                        // Carga del asistente: si no existe, está vacío o no se puede leer, se informa del error con detalle.
                        EnsureReadable(wizardPath, WizardFileName);
                    }
                }
                catch (Exception ex)
                {
                    string label = uninstallMode ? "desinstalación" : "instalación";
                    ReportError(
                        "No se pudo preparar el asistente de " + label + " (extracción o carga de " + wizardFileName + ").\n\n" + ex.Message,
                        ex.ToString(),
                        MessageBoxIcon.Error);
                    return 1;
                }

                return RunWizard(wizardPath, baseDir, args, uninstallMode);
            }
            finally
            {
                if (extracted && tempDir != null)
                {
                    try
                    {
                        Directory.Delete(tempDir, true);
                    }
                    catch (Exception ex)
                    {
                        WriteLog("No se pudo eliminar la carpeta temporal " + tempDir + ": " + ex.Message);
                    }
                }
            }
        }

        private static int RunWizard(string wizardPath, string baseDir, string[] args, bool uninstallMode)
        {
            string windowsDir = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
            string powershell = Path.Combine(windowsDir, @"System32\WindowsPowerShell\v1.0\powershell.exe");
            if (!File.Exists(powershell))
            {
                powershell = "powershell.exe";
            }

            StringBuilder arguments = new StringBuilder();
            arguments.Append("-NoProfile -ExecutionPolicy Bypass -STA -WindowStyle Hidden -File ");
            arguments.Append(Quote(wizardPath));
            if (!uninstallMode)
            {
                arguments.Append(" -SourceDir ");
                arguments.Append(Quote(baseDir));
            }
            if (!HasUserVersion(args))
            {
                string version = GetSetupVersion();
                if (version.Length > 0)
                {
                    arguments.Append(" -Version ");
                    arguments.Append(Quote(version));
                }
            }
            for (int i = 0; i < args.Length; i++)
            {
                if (uninstallMode && IsUninstallFlag(args[i]))
                {
                    continue;
                }
                arguments.Append(' ');
                arguments.Append(Quote(args[i]));
            }

            ProcessStartInfo psi = new ProcessStartInfo();
            psi.FileName = powershell;
            psi.Arguments = arguments.ToString();
            psi.UseShellExecute = false;
            psi.CreateNoWindow = true;
            psi.RedirectStandardOutput = true;
            psi.RedirectStandardError = true;
            // PowerShell escribe su salida redirigida con la página de códigos OEM del sistema;
            // se usa esa misma página para que las tildes de los mensajes de error se lean bien.
            Encoding consoleEncoding = GetConsoleEncoding();
            if (consoleEncoding != null)
            {
                psi.StandardOutputEncoding = consoleEncoding;
                psi.StandardErrorEncoding = consoleEncoding;
            }

            WriteLog("Ejecutando: " + powershell + " " + psi.Arguments);

            int exitCode = 1;
            string outputText = "";
            string errorText = "";
            try
            {
                using (Process process = Process.Start(psi))
                {
                    if (process == null)
                    {
                        throw new InvalidOperationException("No se pudo iniciar el proceso de PowerShell.");
                    }
                    Task<string> outputTask = process.StandardOutput.ReadToEndAsync();
                    Task<string> errorTask = process.StandardError.ReadToEndAsync();
                    process.WaitForExit();
                    exitCode = process.ExitCode;
                    // La lectura se hace con detalle: si falla, se lanza una excepción con el error original.
                    outputText = ReadStream(outputTask, "la salida estándar (stdout)");
                    errorText = ReadStream(errorTask, "la salida de error (stderr)");
                }
            }
            catch (Exception ex)
            {
                string label = uninstallMode ? "desinstalación" : "instalación";
                ReportError(
                    "No se pudo ejecutar el asistente de " + label + " o leer su salida.\n\n" + ex.Message,
                    ex.ToString(),
                    MessageBoxIcon.Error);
                return 1;
            }

            if (!string.IsNullOrWhiteSpace(outputText))
            {
                WriteLog("Salida estándar: " + Truncate(outputText.Trim(), 4000));
            }
            if (!string.IsNullOrWhiteSpace(errorText))
            {
                WriteLog("Salida de error: " + Truncate(errorText.Trim(), 4000));
            }

            if (exitCode != 0)
            {
                string detail = errorText;
                if (string.IsNullOrWhiteSpace(detail))
                {
                    detail = outputText;
                }
                detail = Truncate(detail.Trim(), 1500);
                string label = uninstallMode ? "desinstalación" : "instalación";
                ReportError(
                    "El asistente de " + label + " terminó con errores (código de salida " + exitCode + ").\n\n" + detail,
                    null,
                    MessageBoxIcon.Error);
                return exitCode;
            }

            WriteLog("El asistente de " + (uninstallMode ? "desinstalación" : "instalación") + " terminó correctamente.");
            return 0;
        }

        private static Encoding GetConsoleEncoding()
        {
            try
            {
                return Encoding.GetEncoding(CultureInfo.CurrentCulture.TextInfo.OEMCodePage);
            }
            catch (Exception)
            {
                return null;
            }
        }

        private static string ReadStream(Task<string> task, string streamName)
        {
            try
            {
                return task.Result;
            }
            catch (AggregateException ex)
            {
                AggregateException flat = ex.Flatten();
                StringBuilder detail = new StringBuilder();
                for (int i = 0; i < flat.InnerExceptions.Count; i++)
                {
                    if (i > 0)
                    {
                        detail.Append("; ");
                    }
                    detail.Append(flat.InnerExceptions[i].Message);
                }
                throw new IOException("No se pudo leer " + streamName + " del asistente: " + detail.ToString(), ex);
            }
        }

        // Versión del propio ensamblado: primero la informativa; si falta, ProductVersion del ejecutable.
        private static string GetSetupVersion()
        {
            string version = null;
            try
            {
                object[] attributes = Assembly.GetExecutingAssembly().GetCustomAttributes(typeof(AssemblyInformationalVersionAttribute), false);
                if (attributes != null && attributes.Length > 0)
                {
                    AssemblyInformationalVersionAttribute info = attributes[0] as AssemblyInformationalVersionAttribute;
                    if (info != null)
                    {
                        version = info.InformationalVersion;
                    }
                }
            }
            catch (Exception)
            {
                version = null;
            }
            if (string.IsNullOrWhiteSpace(version))
            {
                try
                {
                    FileVersionInfo fileInfo = FileVersionInfo.GetVersionInfo(Application.ExecutablePath);
                    if (fileInfo != null)
                    {
                        version = fileInfo.ProductVersion;
                    }
                }
                catch (Exception)
                {
                    version = null;
                }
            }
            if (string.IsNullOrWhiteSpace(version))
            {
                return "";
            }
            version = version.Trim();
            // Elimina metadatos tipo "+hash" para dejar solo la versión SemVer.
            int plus = version.IndexOf('+');
            if (plus >= 0)
            {
                version = version.Substring(0, plus).Trim();
            }
            return version;
        }

        // Devuelve true si el usuario ya pasó -Version (separado o con '-Version:').
        private static bool HasUserVersion(string[] args)
        {
            if (args == null)
            {
                return false;
            }
            for (int i = 0; i < args.Length; i++)
            {
                string value = args[i];
                if (value == null)
                {
                    continue;
                }
                string trimmed = value.Trim();
                if (string.Equals(trimmed, "-Version", StringComparison.OrdinalIgnoreCase))
                {
                    return true;
                }
                if (trimmed.StartsWith("-Version:", StringComparison.OrdinalIgnoreCase))
                {
                    return true;
                }
            }
            return false;
        }

        private static bool HasAllScripts(string directory)
        {
            return File.Exists(Path.Combine(directory, WizardFileName))
                && File.Exists(Path.Combine(directory, ReleaseFileName))
                && File.Exists(Path.Combine(directory, UninstallFileName))
                && File.Exists(Path.Combine(directory, UninstallCmdFileName))
                && File.Exists(Path.Combine(directory, UninstallerWizardFileName))
                && File.Exists(Path.Combine(directory, LogoFileName));
        }

        private static bool HasAllUninstallFiles(string directory)
        {
            return File.Exists(Path.Combine(directory, UninstallerWizardFileName))
                && File.Exists(Path.Combine(directory, UninstallFileName))
                && File.Exists(Path.Combine(directory, LogoFileName));
        }

        private static bool IsUninstallFlag(string value)
        {
            if (value == null)
            {
                return false;
            }
            string trimmed = value.Trim();
            return string.Equals(trimmed, "--uninstall", StringComparison.OrdinalIgnoreCase)
                || string.Equals(trimmed, "/uninstall", StringComparison.OrdinalIgnoreCase)
                || string.Equals(trimmed, "-uninstall", StringComparison.OrdinalIgnoreCase);
        }

        private static bool IsUninstallMode(string[] args)
        {
            if (args == null)
            {
                return false;
            }
            for (int i = 0; i < args.Length; i++)
            {
                if (IsUninstallFlag(args[i]))
                {
                    return true;
                }
            }
            return false;
        }

        private static void EnsureReadable(string path, string fileName)
        {
            if (!File.Exists(path))
            {
                throw new FileNotFoundException("No se encontró " + fileName + " en " + Path.GetDirectoryName(path) + ".", path);
            }
            using (FileStream stream = File.OpenRead(path))
            {
                if (stream.Length == 0)
                {
                    throw new InvalidDataException(fileName + " está vacío: " + path);
                }
                if (stream.ReadByte() < 0)
                {
                    throw new InvalidDataException("No se pudo leer " + fileName + ": " + path);
                }
            }
        }

        private static void Extract(string resourceName, string fileName, string directory)
        {
            using (Stream stream = Assembly.GetExecutingAssembly().GetManifestResourceStream(resourceName))
            {
                if (stream == null)
                {
                    throw new InvalidOperationException("Falta el recurso embebido: " + resourceName);
                }
                string destination = Path.Combine(directory, fileName);
                using (FileStream file = File.Create(destination))
                {
                    stream.CopyTo(file);
                }
            }
        }

        // Quoting estándar de Windows (reglas de CommandLineToArgvW): escapa comillas y barras invertidas finales.
        private static string Quote(string value)
        {
            string input = value ?? "";
            StringBuilder sb = new StringBuilder();
            sb.Append('"');
            int backslashes = 0;
            for (int i = 0; i < input.Length; i++)
            {
                char c = input[i];
                if (c == '\\')
                {
                    backslashes++;
                }
                else if (c == '"')
                {
                    sb.Append('\\', backslashes * 2 + 1);
                    sb.Append('"');
                    backslashes = 0;
                }
                else
                {
                    if (backslashes > 0)
                    {
                        sb.Append('\\', backslashes);
                        backslashes = 0;
                    }
                    sb.Append(c);
                }
            }
            if (backslashes > 0)
            {
                sb.Append('\\', backslashes * 2);
            }
            sb.Append('"');
            return sb.ToString();
        }

        private static string Truncate(string value, int max)
        {
            if (string.IsNullOrEmpty(value))
            {
                return "";
            }
            return value.Length <= max ? value : value.Substring(0, max) + "...";
        }
    }
}
