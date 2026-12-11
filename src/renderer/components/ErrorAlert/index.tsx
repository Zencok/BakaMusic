import { useTranslation } from "react-i18next";
import SvgAsset from "@/renderer/components/SvgAsset";
import "./index.scss";

interface IErrorAlertProps {
    message?: string;
    onRetry?: () => void;
    className?: string;
}

export default function ErrorAlert(props: IErrorAlertProps) {
    const { message, onRetry, className } = props;
    const { t } = useTranslation();

    if (!message) {
        return null;
    }

    return (
        <div
            className={className ? `components--error-alert ${className}` : "components--error-alert"}
            role="alert"
        >
            <div className="components--error-alert-content">
                <SvgAsset iconName="x-mark" size={16}></SvgAsset>
                <span className="components--error-alert-message">{message}</span>
            </div>
            {onRetry ? (
                <button
                    type="button"
                    data-type="normalButton"
                    className="components--error-alert-retry"
                    onClick={onRetry}
                >
                    {t("download_page.retry")}
                </button>
            ) : null}
        </div>
    );
}
